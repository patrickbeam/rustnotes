use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Local, Utc};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Key, Layout, Margin, RichText, Stroke, Vec2,
    ViewportCommand, WindowLevel,
};

use crate::domain::{
    ExportDestination, KeywordKind, Note, NoteId, NoteSpace, Settings, SlotIndex, VoidNote,
};
use crate::engine::autopaste::AutoPasteState;
use crate::engine::find::{replace_all, replace_one};
use crate::engine::keyword::parse_header;
use crate::engine::timer::{TimerCommand, TimerState, TimerStatus};
use crate::extensions::ExtensionRegistry;
use crate::integrations::{
    build_bear_url, build_custom_url, build_obsidian_url, execute_url_action, export_all_to_zip,
    export_to_markdown, export_to_pdf, export_to_txt, fetch_daily_rates, is_supported_image_path,
    ocr_image_bytes, ocr_image_file, UrlAction, UrlActionOutcome,
};
use crate::storage::{
    create_backup, list_backups, restore_backup, should_auto_backup, NoteStore,
};
use crate::ui::editor::{
    render_note_pane, CursorPlacement, NotePaneOutput, NotePaneState,
};
use crate::ui::find_bar::{render_find_bar, FindBarAction, FindBarState};
use crate::ui::paper::paint_hairline;
use crate::ui::search_pane::{render_search_pane, SearchPaneAction, SearchPaneState};
use crate::ui::settings_ui::{
    render_settings_window, SettingsAction, SettingsRenderCtx, SettingsUiState,
};
use crate::ui::slot_bar::{render_slot_bar, SlotBarState};
use crate::ui::theme::{hex_to_color32, hex_to_color32_alpha, ThemePalette, ThemeRegistry};
use crate::ui::timer_view::{
    fire_timer_alert, render_fullscreen_timer, render_timer_pill, TimerUiState,
};
use crate::ui::void_modal::{render_void_modal, VoidModalAction, VoidModalState};
use crate::ui::{pointer_pressed_outside, OverlayDismissCtx};

pub struct IpcRequest {
    pub action: UrlAction,
    pub reply: Option<Sender<String>>,
    pub claimed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

pub struct AppLaunchConfig {
    pub data_dir: PathBuf,
    pub demo: bool,
    pub debug: bool,
    pub exit_after_ms: Option<u64>,
    pub ipc_rx: Option<Receiver<IpcRequest>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ActiveOverlay {
    #[default]
    None,
    Export,
    Search,
    Void,
    Settings,
    ConfirmDelete(NoteId),
}

pub struct RustNotesApp {
    pub store: NoteStore,
    pub data_dir: PathBuf,
    pub settings: Settings,
    pub themes: ThemeRegistry,
    pub extensions: ExtensionRegistry,

    pub ephemeral: Vec<Note>,
    pub ephemeral_idx: usize,
    pub slotted: Vec<Note>,
    pub active_slot: SlotIndex,
    pub viewing_slotted: bool,

    pub primary_pane: NotePaneState,
    pub secondary_pane: NotePaneState,
    pub active_pane_is_secondary: bool,
    pub awaiting_arrow_entry: bool,

    pub search_pane: SearchPaneState,
    pub find_bar: FindBarState,
    pub timer: TimerState,
    pub timer_ui: TimerUiState,
    pub autopaste: AutoPasteState,
    last_autopaste_poll_secs: f64,

    pub void_modal: VoidModalState,
    void_notes_cache: Vec<VoidNote>,
    pub settings_ui: SettingsUiState,
    pub slot_bar: SlotBarState,

    pub currency_rates: BTreeMap<String, f64>,
    pub currency_updated_at: Option<DateTime<Utc>>,

    toast: Option<(String, f64)>,
    pub active_overlay: ActiveOverlay,
    overlay_opened_this_frame: bool,
    top_chrome_alpha: f32,
    bottom_chrome_alpha: f32,
    window_visible: bool,
    was_focused: bool,
    pub focus_lost_at: Option<DateTime<Utc>>,
    swipe_accum_x: f32,
    last_swipe_secs: f64,
    last_backup_check_secs: f64,
    last_backup_at: Option<DateTime<Utc>>,
    applied_theme_key: Option<(String, bool, u8)>,

    ipc_rx: Option<Receiver<IpcRequest>>,
    exit_after_ms: Option<u64>,
    started_at: Instant,
    debug_log: bool,
}

impl RustNotesApp {
    pub fn new(config: AppLaunchConfig) -> Result<Self, String> {
        std::fs::create_dir_all(&config.data_dir)
            .map_err(|e| format!("Failed to create data directory: {e}"))?;
        let db_path = config.data_dir.join("notes.db");
        let store = NoteStore::open(&db_path).map_err(|e| format!("Failed to open DB: {e}"))?;
        Self::from_store(store, config)
    }

    pub fn from_store(mut store: NoteStore, config: AppLaunchConfig) -> Result<Self, String> {
        let mut settings = store
            .load_settings()
            .map_err(|e| format!("Failed to load settings: {e}"))?;

        if !settings.restore_pin_state {
            settings.pinned = false;
        }

        // Run startup retention & void auto-empty policies
        let now = Utc::now();
        if let Some(cutoff) = settings.auto_delete_unmodified.cutoff(now) {
            let _ = store.expire_unmodified_before(cutoff);
        }
        if let Some(cutoff) = settings.void_auto_empty.cutoff(now) {
            let _ = store.purge_void_before(cutoff);
        }

        if config.demo {
            seed_demo_notes_if_fresh(&store);
        }

        let mut ephemeral = store
            .list_ephemeral()
            .map_err(|e| format!("Failed to load ephemeral notes: {e}"))?;
        if ephemeral.is_empty() {
            let fresh = store
                .create_ephemeral("")
                .map_err(|e| format!("Failed to seed ephemeral note: {e}"))?;
            ephemeral.push(fresh);
        } else if settings.start_with_new_note && !ephemeral[0].is_empty() {
            if let Ok(fresh) = store.create_ephemeral("") {
                ephemeral.insert(0, fresh);
            }
        }

        let slotted = store
            .list_slotted()
            .map_err(|e| format!("Failed to load slotted notes: {e}"))?;
        let (currency_rates, currency_updated_at) = store
            .load_currency_rates()
            .unwrap_or_else(|_| (BTreeMap::new(), None));
        let void_notes_cache = store.list_void().unwrap_or_default();

        let themes_dir = config.data_dir.join("themes");
        let themes = ThemeRegistry::new(themes_dir);

        let ext_dir = settings
            .custom_extensions_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| config.data_dir.join("extensions"));
        let extensions = ExtensionRegistry::new(Some(ext_dir));

        let initial_theme = themes.resolve(&settings.light_theme).clone();
        let mut settings_ui = SettingsUiState::new(initial_theme);
        settings_ui.backups = list_backups(&config.data_dir.join("backups")).unwrap_or_default();
        let last_backup_at = settings_ui.backups.first().map(|b| b.modified);

        let viewing_slotted = settings.use_slotted_as_main;
        let mut primary_pane = NotePaneState::new("primary");
        primary_pane.request_focus = true;

        let app = Self {
            store,
            data_dir: config.data_dir,
            settings,
            themes,
            extensions,
            ephemeral,
            ephemeral_idx: 0,
            slotted,
            active_slot: SlotIndex::ALL[0],
            viewing_slotted,
            primary_pane,
            secondary_pane: NotePaneState::new("secondary"),
            active_pane_is_secondary: false,
            awaiting_arrow_entry: false,
            search_pane: SearchPaneState::default(),
            find_bar: FindBarState::default(),
            timer: TimerState::default(),
            timer_ui: TimerUiState::default(),
            autopaste: AutoPasteState::default(),
            last_autopaste_poll_secs: 0.0,
            void_modal: VoidModalState::default(),
            void_notes_cache,
            settings_ui,
            slot_bar: SlotBarState::default(),
            currency_rates,
            currency_updated_at,
            toast: None,
            active_overlay: ActiveOverlay::None,
            overlay_opened_this_frame: false,
            top_chrome_alpha: 0.0,
            bottom_chrome_alpha: 0.0,
            window_visible: true,
            was_focused: true,
            focus_lost_at: None,
            swipe_accum_x: 0.0,
            last_swipe_secs: 0.0,
            last_backup_check_secs: 0.0,
            last_backup_at,
            applied_theme_key: None,
            ipc_rx: config.ipc_rx,
            exit_after_ms: config.exit_after_ms,
            started_at: Instant::now(),
            debug_log: config.debug,
        };

        Ok(app)
    }

    pub fn reload_notes(&mut self) {
        if let Ok(mut eph) = self.store.list_ephemeral() {
            if eph.is_empty() {
                if let Ok(fresh) = self.store.create_ephemeral("") {
                    eph.push(fresh);
                }
            }
            self.ephemeral = eph;
            if self.ephemeral_idx >= self.ephemeral.len() {
                self.ephemeral_idx = self.ephemeral.len().saturating_sub(1);
            }
        }
        if let Ok(slot) = self.store.list_slotted() {
            self.slotted = slot;
        }
        self.void_notes_cache = self.store.list_void().unwrap_or_default();
    }

    pub fn current_ephemeral(&self) -> &Note {
        &self.ephemeral[self.ephemeral_idx.min(self.ephemeral.len() - 1)]
    }

    pub fn current_slotted(&self) -> &Note {
        let idx = (self.active_slot.get() as usize).min(self.slotted.len().saturating_sub(1));
        &self.slotted[idx]
    }

    fn current_focused_note(&self) -> &Note {
        if self.settings.split_screen {
            if self.active_pane_is_secondary {
                self.current_slotted()
            } else {
                self.current_ephemeral()
            }
        } else if self.viewing_slotted {
            self.current_slotted()
        } else {
            self.current_ephemeral()
        }
    }

    fn current_focused_note_mut(&mut self) -> &mut Note {
        if self.settings.split_screen {
            if self.active_pane_is_secondary {
                let idx =
                    (self.active_slot.get() as usize).min(self.slotted.len().saturating_sub(1));
                &mut self.slotted[idx]
            } else {
                let idx = self.ephemeral_idx.min(self.ephemeral.len() - 1);
                &mut self.ephemeral[idx]
            }
        } else if self.viewing_slotted {
            let idx = (self.active_slot.get() as usize).min(self.slotted.len().saturating_sub(1));
            &mut self.slotted[idx]
        } else {
            let idx = self.ephemeral_idx.min(self.ephemeral.len() - 1);
            &mut self.ephemeral[idx]
        }
    }

    fn persist_note_by_id(&self, id: &NoteId, content: &str) {
        let _ = self.store.update_note_content(id, content);
    }

    fn save_settings(&self) {
        let _ = self.store.save_settings(&self.settings);
    }

    fn show_toast(&mut self, msg: impl Into<String>, now_secs: f64) {
        self.toast = Some((msg.into(), now_secs));
    }

    pub fn open_overlay(&mut self, overlay: ActiveOverlay) {
        self.search_pane.clear_transient();
        self.void_modal.confirm_empty = false;
        match &overlay {
            ActiveOverlay::None => {
                self.close_overlay();
                return;
            }
            ActiveOverlay::Void => {
                self.void_notes_cache = self.store.list_void().unwrap_or_default();
            }
            ActiveOverlay::Settings => {
                self.settings_ui.backups =
                    list_backups(&self.data_dir.join("backups")).unwrap_or_default();
            }
            ActiveOverlay::Search => {
                self.search_pane.prepare_open(self.viewing_slotted);
            }
            ActiveOverlay::Export | ActiveOverlay::ConfirmDelete(_) => {}
        }
        self.active_overlay = overlay;
        self.overlay_opened_this_frame = true;
    }

    pub fn toggle_overlay(&mut self, overlay: ActiveOverlay) {
        if self.active_overlay == overlay {
            self.close_overlay();
        } else {
            self.open_overlay(overlay);
        }
    }

    pub fn close_overlay(&mut self) {
        self.active_overlay = ActiveOverlay::None;
        self.overlay_opened_this_frame = false;
        self.void_modal.confirm_empty = false;
        self.search_pane.clear_transient();
    }

    fn is_modal_open(&self) -> bool {
        matches!(
            self.active_overlay,
            ActiveOverlay::Search
                | ActiveOverlay::Settings
                | ActiveOverlay::Void
                | ActiveOverlay::ConfirmDelete(_)
        )
    }

    /// Clean up the currently viewed ephemeral note if it is empty before leaving it.
    pub fn cleanup_empty_current_ephemeral(&mut self) {
        if self.ephemeral.len() <= 1 {
            return;
        }
        let idx = self.ephemeral_idx.min(self.ephemeral.len() - 1);
        if self.ephemeral[idx].is_empty() {
            let id = self.ephemeral[idx].id.clone();
            if self.store.delete_ephemeral_if_empty(&id).unwrap_or(false) {
                self.ephemeral.remove(idx);
                if self.ephemeral_idx >= self.ephemeral.len() {
                    self.ephemeral_idx = self.ephemeral.len().saturating_sub(1);
                }
            }
        }
    }

    /// Step toward newer notes (`Ctrl+[`). Stepping past index 0 creates a fresh note!
    pub fn step_newer_or_create(&mut self) {
        if self.viewing_slotted && !self.settings.split_screen {
            let cur = self.active_slot.get();
            let prev = if cur == 0 { 8 } else { cur - 1 };
            self.active_slot = SlotIndex::new(prev).unwrap();
            self.awaiting_arrow_entry = true;
            return;
        }

        if self.ephemeral_idx == 0 {
            if !self.ephemeral[0].is_empty() {
                if let Ok(fresh) = self.store.create_ephemeral("") {
                    self.ephemeral.insert(0, fresh);
                    self.ephemeral_idx = 0;
                    self.primary_pane.request_focus = true;
                    self.primary_pane.pending_cursor_placement = Some(CursorPlacement::Start);
                }
            }
        } else {
            let leaving_id = self.ephemeral[self.ephemeral_idx].id.clone();
            let leaving_empty = self.ephemeral[self.ephemeral_idx].is_empty();
            self.ephemeral_idx -= 1;
            if leaving_empty && self.ephemeral.len() > 1 {
                if self
                    .store
                    .delete_ephemeral_if_empty(&leaving_id)
                    .unwrap_or(false)
                {
                    if let Some(pos) = self.ephemeral.iter().position(|n| n.id == leaving_id) {
                        self.ephemeral.remove(pos);
                        if pos < self.ephemeral_idx {
                            self.ephemeral_idx = self.ephemeral_idx.saturating_sub(1);
                        }
                    }
                }
            }
            self.awaiting_arrow_entry = true;
        }
    }

    /// Step toward older notes (`Ctrl+]`).
    pub fn step_older(&mut self) {
        if self.viewing_slotted && !self.settings.split_screen {
            let next = (self.active_slot.get() + 1) % 9;
            self.active_slot = SlotIndex::new(next).unwrap();
            self.awaiting_arrow_entry = true;
            return;
        }

        if self.ephemeral_idx + 1 < self.ephemeral.len() {
            let leaving_id = self.ephemeral[self.ephemeral_idx].id.clone();
            let leaving_empty = self.ephemeral[self.ephemeral_idx].is_empty();
            let target_id = self.ephemeral[self.ephemeral_idx + 1].id.clone();
            if leaving_empty && self.ephemeral.len() > 1 {
                if self
                    .store
                    .delete_ephemeral_if_empty(&leaving_id)
                    .unwrap_or(false)
                {
                    self.ephemeral.retain(|n| n.id != leaving_id);
                }
            }
            if let Some(new_idx) = self.ephemeral.iter().position(|n| n.id == target_id) {
                self.ephemeral_idx = new_idx;
            }
            self.awaiting_arrow_entry = true;
        }
    }

    pub fn jump_to_front(&mut self) {
        if self.viewing_slotted && !self.settings.split_screen {
            self.active_slot = SlotIndex::ALL[0];
            return;
        }
        if self.ephemeral_idx != 0 {
            self.cleanup_empty_current_ephemeral();
            self.ephemeral_idx = 0;
            self.awaiting_arrow_entry = true;
        }
    }

    pub fn promote_current_ephemeral(&mut self) -> bool {
        if self.viewing_slotted && !self.settings.split_screen {
            return false;
        }
        let id = self.current_ephemeral().id.clone();
        if self.store.promote_to_front(&id).unwrap_or(false) {
            self.reload_notes();
            self.ephemeral_idx = 0;
            return true;
        }
        false
    }

    pub fn swap_space(&mut self) {
        if !self.viewing_slotted {
            self.cleanup_empty_current_ephemeral();
        }
        self.viewing_slotted = !self.viewing_slotted;
        self.awaiting_arrow_entry = true;
    }

    pub fn toggle_split_screen(&mut self) {
        self.settings.split_screen = !self.settings.split_screen;
        self.save_settings();
    }

    pub fn create_new_note_or_warn(&mut self, now_secs: f64) {
        if self.viewing_slotted && !self.settings.split_screen {
            self.viewing_slotted = false;
        }
        if self.ephemeral[0].is_empty() && self.ephemeral_idx == 0 {
            self.primary_pane.request_focus = true;
            self.show_toast("Don't waste trees. Use this note.", now_secs);
            return;
        }
        if self.ephemeral[0].is_empty() {
            self.cleanup_empty_current_ephemeral();
            self.ephemeral_idx = 0;
            self.primary_pane.request_focus = true;
            self.primary_pane.pending_cursor_placement = Some(CursorPlacement::Start);
            self.show_toast("Don't waste trees. Use this note.", now_secs);
            return;
        }
        self.cleanup_empty_current_ephemeral();
        if let Ok(fresh) = self.store.create_ephemeral("") {
            self.ephemeral.insert(0, fresh);
            self.ephemeral_idx = 0;
            self.active_pane_is_secondary = false;
            self.primary_pane.request_focus = true;
            self.primary_pane.pending_cursor_placement = Some(CursorPlacement::Start);
        }
    }

    pub fn open_note_by_id(&mut self, id: &NoteId) {
        if let Some(pos) = self.ephemeral.iter().position(|n| &n.id == id) {
            if !self.viewing_slotted && pos != self.ephemeral_idx {
                let leaving_id = self.ephemeral[self.ephemeral_idx].id.clone();
                if self.ephemeral[self.ephemeral_idx].is_empty() && self.ephemeral.len() > 1 {
                    if self
                        .store
                        .delete_ephemeral_if_empty(&leaving_id)
                        .unwrap_or(false)
                    {
                        self.ephemeral.retain(|n| n.id != leaving_id);
                    }
                }
            }
            if let Some(new_pos) = self.ephemeral.iter().position(|n| &n.id == id) {
                self.ephemeral_idx = new_pos;
            }
            self.viewing_slotted = false;
            self.active_pane_is_secondary = false;
            self.primary_pane.request_focus = true;
        } else if let Some(slot_note) = self.slotted.iter().find(|n| &n.id == id) {
            if let NoteSpace::Slotted(slot) = slot_note.space {
                self.active_slot = slot;
                if self.settings.split_screen {
                    self.active_pane_is_secondary = true;
                    self.secondary_pane.request_focus = true;
                } else {
                    self.viewing_slotted = true;
                    self.primary_pane.request_focus = true;
                }
            }
        }
    }

    pub fn delete_ephemeral_note(&mut self, id: &NoteId) {
        if self.store.delete_to_void(id).unwrap_or(false) {
            self.reload_notes();
        }
    }

    /// Evaluate `new_note_after` focus-loss policy when focus returns.
    pub fn check_focus_regained(&mut self, now: DateTime<Utc>) -> bool {
        let Some(lost_at) = self.focus_lost_at.take() else {
            return false;
        };
        let Some(threshold) = self.settings.new_note_after.duration() else {
            return false;
        };
        if now.signed_duration_since(lost_at) >= threshold {
            if !self.ephemeral[0].is_empty() {
                if let Ok(fresh) = self.store.create_ephemeral("") {
                    self.ephemeral.insert(0, fresh);
                }
            }
            self.ephemeral_idx = 0;
            self.viewing_slotted = false;
            self.primary_pane.request_focus = true;
            self.primary_pane.pending_cursor_placement = Some(CursorPlacement::Start);
            return true;
        }
        false
    }

    /// Apply a URL scheme action against live state and return the reply payload for IPC.
    pub fn apply_url_action(&mut self, action: &UrlAction) -> Result<(UrlActionOutcome, String), String> {
        let outcome = execute_url_action(action, &mut self.store)?;
        match &outcome {
            UrlActionOutcome::Opened => Ok((outcome, r#"{"status":"opened"}"#.to_owned())),
            UrlActionOutcome::NoteChanged(id) => {
                let id_cloned = id.clone();
                let reply = format!(r#"{{"status":"ok","id":"{}"}}"#, id_cloned.as_str());
                self.reload_notes();
                self.open_note_by_id(&id_cloned);
                Ok((outcome, reply))
            }
            UrlActionOutcome::TogglePin => {
                self.settings.pinned = !self.settings.pinned;
                self.save_settings();
                Ok((
                    outcome,
                    format!(r#"{{"status":"ok","pinned":{}}}"#, self.settings.pinned),
                ))
            }
            UrlActionOutcome::ToggleVisibility => {
                self.window_visible = !self.window_visible;
                Ok((
                    outcome,
                    format!(r#"{{"status":"ok","visible":{}}}"#, self.window_visible),
                ))
            }
            UrlActionOutcome::Reloaded => {
                self.reload_notes();
                Ok((outcome, r#"{"status":"reloaded"}"#.to_owned()))
            }
            UrlActionOutcome::SearchResults { json, .. } => {
                let payload = json.clone();
                Ok((outcome, payload))
            }
        }
    }

    fn export_current_note(&mut self, dest: ExportDestination, now_secs: f64) {
        let content = self.current_focused_note().content.clone();
        let exports_dir = self.data_dir.join("exports");
        let stamp = Local::now().format("%Y%m%d-%H%M%S");
        match dest {
            ExportDestination::PlainText => {
                let path = exports_dir.join(format!("note-{stamp}.txt"));
                match export_to_txt(&content, &path, &self.settings) {
                    Ok(()) => self.show_toast(format!("Exported {}", path.display()), now_secs),
                    Err(e) => self.show_toast(format!("Export failed: {e}"), now_secs),
                }
            }
            ExportDestination::Markdown => {
                let path = exports_dir.join(format!("note-{stamp}.md"));
                match export_to_markdown(&content, &path, &self.settings) {
                    Ok(()) => self.show_toast(format!("Exported {}", path.display()), now_secs),
                    Err(e) => self.show_toast(format!("Export failed: {e}"), now_secs),
                }
            }
            ExportDestination::Pdf => {
                let path = exports_dir.join(format!("note-{stamp}.pdf"));
                match export_to_pdf(&content, &path, &self.settings) {
                    Ok(()) => self.show_toast(format!("Exported {}", path.display()), now_secs),
                    Err(e) => self.show_toast(format!("Export failed: {e}"), now_secs),
                }
            }
            ExportDestination::Obsidian => {
                let url = build_obsidian_url(&content, &self.settings);
                open_external_url(&url);
                self.show_toast("Sent to Obsidian", now_secs);
            }
            ExportDestination::Bear => {
                let url = build_bear_url(&content, &self.settings);
                open_external_url(&url);
                self.show_toast("Sent to Bear", now_secs);
            }
            ExportDestination::CustomUrl => {
                if let Some(url) = build_custom_url(&content, &self.settings) {
                    open_external_url(&url);
                    self.show_toast("Opened custom export URL", now_secs);
                } else {
                    self.show_toast("Set a custom URL template in Settings -> Export", now_secs);
                }
            }
        }
    }

    fn export_all_zip(&mut self, now_secs: f64) {
        let mut all = self.ephemeral.clone();
        all.extend(self.slotted.clone());
        let path = self
            .data_dir
            .join("exports")
            .join(format!("rustnotes-all-{}.zip", Local::now().format("%Y%m%d-%H%M%S")));
        match export_all_to_zip(&all, &path, &self.settings) {
            Ok(n) => self.show_toast(format!("Exported {n} notes to {}", path.display()), now_secs),
            Err(e) => self.show_toast(format!("ZIP export failed: {e}"), now_secs),
        }
    }

    fn insert_text_into_active_note(&mut self, snippet: &str, delimiter: &str) {
        let note = self.current_focused_note_mut();
        if !note.content.is_empty() && !delimiter.is_empty() && !note.content.ends_with(delimiter) {
            note.content.push_str(delimiter);
        }
        note.content.push_str(snippet);
        let id = note.id.clone();
        let updated = note.content.clone();
        self.persist_note_by_id(&id, &updated);
    }

    fn run_ocr_from_clipboard(&mut self, now_secs: f64) {
        let Ok(mut cb) = arboard::Clipboard::new() else {
            self.show_toast("Clipboard unavailable", now_secs);
            return;
        };
        let Ok(img) = cb.get_image() else {
            self.show_toast("No image found in clipboard", now_secs);
            return;
        };
        let png = encode_rgba_to_png(img.width as u32, img.height as u32, &img.bytes);
        match ocr_image_bytes(&png, "png") {
            Ok(text) if !text.is_empty() => {
                self.insert_text_into_active_note(&text, "\n");
                self.show_toast("Inserted OCR text from clipboard", now_secs);
            }
            Ok(_) => self.show_toast("OCR found no text in clipboard image", now_secs),
            Err(e) => self.show_toast(format!("OCR error: {e}"), now_secs),
        }
    }

    fn handle_pane_output(&mut self, out: NotePaneOutput, note_id: &NoteId, content: &str, now_secs: f64) {
        if out.content_changed {
            self.persist_note_by_id(note_id, content);
        }
        if let Some((text, toast_msg)) = out.copy_and_toast {
            copy_to_clipboard(&text);
            self.show_toast(toast_msg, now_secs);
        }
        if let Some(url) = out.open_url {
            open_external_url(&url);
            self.show_toast("Opened link", now_secs);
        }
        if let Some(cmd) = out.timer_command {
            let label = match &cmd {
                TimerCommand::Stop => "Timer stopped",
                TimerCommand::PauseResume => "Timer toggled",
                TimerCommand::Restart => "Timer restarted",
                _ => "Timer started",
            };
            self.timer.execute(cmd, Local::now());
            if self.timer.status() == TimerStatus::Idle {
                self.timer_ui.fullscreen = false;
                self.timer_ui.alert_banner = None;
            }
            self.show_toast(label, now_secs);
        }
        if let Some(line) = out.autopaste_toggle {
            let seed = arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok());
            let active = self.autopaste.toggle_from_line(&line, seed);
            if active {
                self.show_toast("AutoPaste active", now_secs);
            } else {
                self.show_toast("AutoPaste stopped", now_secs);
            }
        }
        if out.open_find_bar {
            self.find_bar.open_bar(None);
        }
        if let Some(msg) = out.toast {
            self.show_toast(msg, now_secs);
        }
    }

    fn drain_ipc(&mut self, ctx: &egui::Context, now_secs: f64) {
        let mut pending = Vec::new();
        if let Some(rx) = &self.ipc_rx {
            while let Ok(req) = rx.try_recv() {
                pending.push(req);
            }
        }
        for req in pending {
            if req.claimed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                continue;
            }
            if self.debug_log {
                eprintln!("[rustnotes] IPC action: {:?}", req.action);
            }
            match self.apply_url_action(&req.action) {
                Ok((outcome, reply_json)) => {
                    match outcome {
                        UrlActionOutcome::Opened | UrlActionOutcome::NoteChanged(_) => {
                            self.window_visible = true;
                            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                            ctx.send_viewport_cmd(ViewportCommand::Focus);
                        }
                        UrlActionOutcome::TogglePin => {
                            let lvl = if self.settings.pinned {
                                WindowLevel::AlwaysOnTop
                            } else {
                                WindowLevel::Normal
                            };
                            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(lvl));
                            self.show_toast(
                                if self.settings.pinned { "Pinned" } else { "Unpinned" },
                                now_secs,
                            );
                        }
                        UrlActionOutcome::ToggleVisibility => {
                            ctx.send_viewport_cmd(ViewportCommand::Visible(self.window_visible));
                            if self.window_visible {
                                ctx.send_viewport_cmd(ViewportCommand::Focus);
                            }
                        }
                        UrlActionOutcome::Reloaded => {
                            self.show_toast("Reloaded database", now_secs);
                        }
                        UrlActionOutcome::SearchResults { x_success, .. } => {
                            if let Some(cb_url) = x_success {
                                open_external_url(&cb_url);
                            }
                        }
                    }
                    if let Some(tx) = req.reply {
                        let _ = tx.send(reply_json);
                    }
                }
                Err(err) => {
                    if let Some(tx) = req.reply {
                        let _ = tx.send(format!(r#"{{"error":{}}}"#, serde_json::to_string(&err).unwrap_or_default()));
                    }
                }
            }
        }
    }

    fn handle_global_shortcuts(&mut self, ctx: &egui::Context, now_secs: f64) {
        if self.active_overlay != ActiveOverlay::None {
            return;
        }

        // Arrow-key entry into note editor right after navigating notes
        if self.awaiting_arrow_entry {
            let enter_start = ctx.input(|i| i.key_pressed(Key::ArrowDown) || i.key_pressed(Key::ArrowRight));
            let enter_end = ctx.input(|i| i.key_pressed(Key::ArrowUp) || i.key_pressed(Key::ArrowLeft));
            if enter_start || enter_end {
                let target_pane = if self.settings.split_screen && self.active_pane_is_secondary {
                    &mut self.secondary_pane
                } else {
                    &mut self.primary_pane
                };
                target_pane.request_focus = true;
                target_pane.pending_cursor_placement = Some(if enter_start {
                    CursorPlacement::Start
                } else {
                    CursorPlacement::End
                });
                self.awaiting_arrow_entry = false;
            }
        }

        let ctrl = ctx.input(|i| i.modifiers.command || i.modifiers.ctrl);
        let shift = ctx.input(|i| i.modifiers.shift);
        let alt = ctx.input(|i| i.modifiers.alt);

        // Horizontal scroll swipe gesture for note navigation
        let scroll_x = ctx.input(|i| i.smooth_scroll_delta.x);
        if scroll_x.abs() > 2.0 {
            self.swipe_accum_x += scroll_x;
            if (now_secs - self.last_swipe_secs) > 0.35 && self.swipe_accum_x.abs() >= 65.0 {
                if self.swipe_accum_x > 0.0 {
                    self.step_newer_or_create();
                } else {
                    self.step_older();
                }
                self.swipe_accum_x = 0.0;
                self.last_swipe_secs = now_secs;
            }
        } else {
            self.swipe_accum_x *= 0.8;
        }

        if !ctrl || alt {
            return;
        }

        // Cmd/Ctrl+N create new ephemeral note
        if !shift && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::N)) {
            self.create_new_note_or_warn(now_secs);
            return;
        }

        // Ctrl+[ / Ctrl+] note navigation
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::OpenBracket)) {
            self.step_newer_or_create();
            self.slot_bar.touch(now_secs);
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::CloseBracket)) {
            self.step_older();
            self.slot_bar.touch(now_secs);
            return;
        }

        // Ctrl+Shift+1 promote current ephemeral note to front
        if shift
            && ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::Num1)
            })
        {
            if self.promote_current_ephemeral() {
                self.show_toast("Promoted note to front", now_secs);
            }
            return;
        }

        // Ctrl+1..9 slot jump or jump to front
        if !shift {
            let num_keys = [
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
            for (idx, key) in num_keys.iter().enumerate() {
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, *key)) {
                    if idx == 0 && !self.viewing_slotted && !self.settings.split_screen && !self.settings.enable_slot_number_shortcuts {
                        self.jump_to_front();
                    } else if self.viewing_slotted || self.settings.split_screen || self.settings.enable_slot_number_shortcuts {
                        if idx == 0 && !self.viewing_slotted && !self.settings.split_screen && self.ephemeral_idx > 0 {
                            self.jump_to_front();
                        } else if let Some(slot) = SlotIndex::new(idx as u8) {
                            self.active_slot = slot;
                            if !self.settings.split_screen {
                                self.viewing_slotted = true;
                            } else {
                                self.active_pane_is_secondary = true;
                                self.secondary_pane.request_focus = true;
                            }
                            self.slot_bar.touch(now_secs);
                        }
                    }
                    return;
                }
            }
        }

        // Ctrl+T swap space / Ctrl+Shift+T toggle split screen
        if shift
            && ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::T)
            })
        {
            self.toggle_split_screen();
            self.slot_bar.touch(now_secs);
            return;
        }
        if !shift && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::T)) {
            self.swap_space();
            self.slot_bar.touch(now_secs);
            return;
        }

        // Ctrl+Shift+F Find & Replace / Ctrl+F Search pane
        if shift
            && ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::F)
            })
        {
            let selected_text = self.selected_text_in_active_pane();
            self.find_bar.open_bar(selected_text);
            return;
        }
        if !shift && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)) {
            self.open_overlay(ActiveOverlay::Search);
            return;
        }

        // Ctrl+D delete current ephemeral note to Void
        if !shift && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::D)) {
            if !self.viewing_slotted || (self.settings.split_screen && !self.active_pane_is_secondary) {
                let id = self.current_ephemeral().id.clone();
                if self.settings.suppress_delete_warning {
                    self.delete_ephemeral_note(&id);
                    self.show_toast("Moved note to The Void", now_secs);
                } else {
                    self.open_overlay(ActiveOverlay::ConfirmDelete(id));
                }
            }
            return;
        }

        // Ctrl+P toggle pin always-on-top
        if !shift && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::P)) {
            self.settings.pinned = !self.settings.pinned;
            self.save_settings();
            let lvl = if self.settings.pinned {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            };
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(lvl));
            self.show_toast(
                if self.settings.pinned { "Pinned on top" } else { "Unpinned" },
                now_secs,
            );
            return;
        }

        // Ctrl++ / Ctrl+- font sizing
        if ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::COMMAND, Key::Plus)
                || i.consume_key(egui::Modifiers::COMMAND, Key::Equals)
        }) {
            self.settings.increase_text_size();
            self.save_settings();
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Minus)) {
            self.settings.decrease_text_size();
            self.save_settings();
            return;
        }

        // Ctrl+S quick export
        if !shift && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::S)) {
            let dest = self
                .settings
                .quick_export_destination
                .unwrap_or(ExportDestination::PlainText);
            self.export_current_note(dest, now_secs);
            return;
        }

        // Ctrl+, open settings
        if !shift && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Comma)) {
            self.toggle_overlay(ActiveOverlay::Settings);
            return;
        }

        // Ctrl+W close window
        if !shift && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::W)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn selected_text_in_active_pane(&self) -> Option<String> {
        let pane = if self.settings.split_screen && self.active_pane_is_secondary {
            &self.secondary_pane
        } else {
            &self.primary_pane
        };
        let (a, b) = pane.last_selection?;
        let text = &self.current_focused_note().content;
        if a < b && b <= text.len() && text.is_char_boundary(a) && text.is_char_boundary(b) {
            Some(text[a..b].to_owned())
        } else {
            None
        }
    }
}

impl eframe::App for RustNotesApp {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if self.settings.translucent_mode {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            let theme = self
                .themes
                .resolve_for_space(&self.settings, self.viewing_slotted, visuals.dark_mode);
            let c = hex_to_color32(&theme.background);
            egui::Rgba::from(c).to_array()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_ui(ctx);
    }
}

impl RustNotesApp {
    pub fn update_ui(&mut self, ctx: &egui::Context) {
        let now_secs = ctx.input(|i| i.time);
        let had_popup_open = ctx.memory(|m| m.any_popup_open());

        // Automated GUI smoke-test exit flag
        if let Some(limit_ms) = self.exit_after_ms {
            if self.started_at.elapsed() >= Duration::from_millis(limit_ms) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        // 1. Drain IPC requests
        self.drain_ipc(ctx, now_secs);

        // 2. Track window focus for `new_note_after` and `hide_on_blur`
        if let Some(focused) = ctx.input(|i| i.viewport().focused) {
            if self.was_focused && !focused {
                self.focus_lost_at = Some(Utc::now());
                if self.settings.hide_on_blur && !self.settings.pinned {
                    self.window_visible = false;
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                }
            } else if !self.was_focused && focused {
                self.window_visible = true;
                self.check_focus_regained(Utc::now());
            }
            self.was_focused = focused;
        }

        // 3. Tick live Timer
        if self.timer.status() == TimerStatus::Running {
            let dt = match self.timer_ui.last_tick_secs {
                Some(prev) => (now_secs - prev).clamp(0.0, 2.0),
                None => 0.0,
            };
            self.timer_ui.last_tick_secs = Some(now_secs);
            if let Some(alert) = self.timer.tick(dt) {
                fire_timer_alert(&alert, &self.settings, &mut self.timer_ui);
            }
            ctx.request_repaint_after(Duration::from_millis(200));
        } else {
            self.timer_ui.last_tick_secs = Some(now_secs);
        }

        // 4. Poll clipboard when AutoPaste is active
        if self.autopaste.active {
            if (now_secs - self.last_autopaste_poll_secs) >= 0.35 {
                self.last_autopaste_poll_secs = now_secs;
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    if let Ok(raw) = cb.get_text() {
                        let is_code = parse_header(&self.current_focused_note().content, &self.settings).kind
                            == Some(KeywordKind::Code);
                        let delim = self.autopaste.delimiter.clone();
                        if let Some(piece) = self.autopaste.on_clipboard_text(&raw, is_code, &self.settings) {
                            self.insert_text_into_active_note(&piece, &delim);
                            self.show_toast("AutoPasted clipboard item", now_secs);
                        }
                    }
                }
            }
            ctx.request_repaint_after(Duration::from_millis(350));
        }

        // 5. Periodic auto-backup check (every 60s)
        if (now_secs - self.last_backup_check_secs) >= 60.0 {
            self.last_backup_check_secs = now_secs;
            let now_utc = Utc::now();
            if should_auto_backup(self.last_backup_at, self.settings.backup_interval, now_utc) {
                if let Some(db_path) = self.store.db_path().map(Path::to_path_buf) {
                    let backup_dir = self.data_dir.join("backups");
                    if create_backup(&db_path, &backup_dir, self.settings.clamped_backups_to_keep())
                        .is_ok()
                    {
                        self.last_backup_at = Some(now_utc);
                        self.settings_ui.backups = list_backups(&backup_dir).unwrap_or_default();
                    }
                }
            }
        }

        // 6. Drag-and-drop image OCR
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            if let Some(path) = file.path {
                if is_supported_image_path(&path) {
                    match ocr_image_file(&path) {
                        Ok(text) if !text.is_empty() => {
                            self.insert_text_into_active_note(&text, "\n");
                            self.show_toast(
                                format!("OCR inserted from {}", path.file_name().and_then(|n| n.to_str()).unwrap_or("image")),
                                now_secs,
                            );
                        }
                        Ok(_) => self.show_toast("OCR found no text in dropped image", now_secs),
                        Err(e) => self.show_toast(format!("OCR error: {e}"), now_secs),
                    }
                }
            }
        }

        // 7. Apply active stationery theme visuals
        let system_dark = ctx.style().visuals.dark_mode;
        let active_theme = self
            .themes
            .resolve_for_space(&self.settings, self.viewing_slotted, system_dark)
            .clone();
        let bar_alpha: u8 = if self.settings.translucent_mode && !self.settings.solid_bars_when_translucent {
            (self.settings.translucency_opacity.clamp(0.25, 1.0) * 255.0) as u8
        } else {
            255
        };
        let theme_key = (active_theme.name.clone(), self.settings.translucent_mode, bar_alpha);
        if self.applied_theme_key.as_ref() != Some(&theme_key) {
            apply_stationery_visuals(ctx, &active_theme, &self.settings);
            self.applied_theme_key = Some(theme_key);
        }

        // 8. Global shortcuts
        self.handle_global_shortcuts(ctx, now_secs);

        // 9. Expire toast after 2.4s
        if let Some((_, shown_at)) = &self.toast {
            if (now_secs - shown_at) > 2.4 {
                self.toast = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(150));
            }
        }

        // Fullscreen Timer view overrides the main canvas cleanly
        if self.timer_ui.fullscreen && self.timer.status() != TimerStatus::Idle {
            egui::CentralPanel::default()
                .frame(Frame::NONE)
                .show(ctx, |ui| {
                    render_fullscreen_timer(ui, &mut self.timer, &active_theme, &mut self.timer_ui);
                });
            return;
        }

        let hairline = hex_to_color32(&active_theme.type_hyper_light);
        let fg_main = hex_to_color32(&active_theme.type_main);
        let fg_subtle = hex_to_color32(&active_theme.type_subtle);
        let accent1 = hex_to_color32(&active_theme.accent1_main);

        // 10. Full-bleed Central Note Canvas (Single or Split Screen)
        let mut slot_anchor_rect: Option<egui::Rect> = None;

        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                let find_matches = if self.find_bar.open {
                    self.find_bar.matches.clone()
                } else {
                    Vec::new()
                };
                let active_match = if self.find_bar.open {
                    self.find_bar.active_match()
                } else {
                    None
                };

                if self.settings.split_screen {
                    let full = ui.available_rect_before_wrap();
                    let (ephemeral_rect, slotted_rect) = if self.settings.split_horizontally {
                        let half_h = (full.height() - 1.0) * 0.5;
                        let top = egui::Rect::from_min_size(full.min, Vec2::new(full.width(), half_h));
                        let bot = egui::Rect::from_min_size(
                            egui::Pos2::new(full.left(), full.top() + half_h + 1.0),
                            Vec2::new(full.width(), half_h),
                        );
                        paint_hairline(
                            ui.painter(),
                            egui::Pos2::new(full.left(), full.top() + half_h),
                            egui::Pos2::new(full.right(), full.top() + half_h),
                            hairline,
                        );
                        (top, bot)
                    } else {
                        let half_w = (full.width() - 1.0) * 0.5;
                        let left = egui::Rect::from_min_size(full.min, Vec2::new(half_w, full.height()));
                        let right = egui::Rect::from_min_size(
                            egui::Pos2::new(full.left() + half_w + 1.0, full.top()),
                            Vec2::new(half_w, full.height()),
                        );
                        paint_hairline(
                            ui.painter(),
                            egui::Pos2::new(full.left() + half_w, full.top()),
                            egui::Pos2::new(full.left() + half_w, full.bottom()),
                            hairline,
                        );
                        (left, right)
                    };

                    // Primary pane: Ephemeral
                    let eph_theme = self
                        .themes
                        .resolve_for_space(&self.settings, false, system_dark)
                        .clone();
                    let eph_idx = self.ephemeral_idx.min(self.ephemeral.len() - 1);
                    let eph_id = self.ephemeral[eph_idx].id.clone();
                    let mut eph_content = self.ephemeral[eph_idx].content.clone();
                    let eph_fm: &[std::ops::Range<usize>] = if !self.active_pane_is_secondary {
                        &find_matches
                    } else {
                        &[]
                    };
                    let eph_am = if !self.active_pane_is_secondary {
                        active_match.as_ref()
                    } else {
                        None
                    };
                    let mut eph_ui = ui.new_child(egui::UiBuilder::new().max_rect(ephemeral_rect));
                    let eph_out = render_note_pane(
                        &mut eph_ui,
                        &eph_id,
                        &mut eph_content,
                        self.settings.paper_type,
                        &self.settings,
                        &eph_theme,
                        &self.currency_rates,
                        &self.extensions,
                        eph_fm,
                        eph_am,
                        self.find_bar.open,
                        &mut self.primary_pane,
                    );
                    if eph_out.focused {
                        self.active_pane_is_secondary = false;
                    }
                    if eph_out.content_changed {
                        self.ephemeral[eph_idx].content = eph_content.clone();
                    }
                    self.handle_pane_output(eph_out, &eph_id, &eph_content, now_secs);

                    // Secondary pane: Slotted
                    let slot_theme = self
                        .themes
                        .resolve_for_space(&self.settings, true, system_dark)
                        .clone();
                    let slot_paper = self
                        .settings
                        .slotted_paper_type
                        .unwrap_or(self.settings.paper_type);
                    let slot_idx =
                        (self.active_slot.get() as usize).min(self.slotted.len().saturating_sub(1));
                    let slot_id = self.slotted[slot_idx].id.clone();
                    let mut slot_content = self.slotted[slot_idx].content.clone();
                    let slot_fm: &[std::ops::Range<usize>] = if self.active_pane_is_secondary {
                        &find_matches
                    } else {
                        &[]
                    };
                    let slot_am = if self.active_pane_is_secondary {
                        active_match.as_ref()
                    } else {
                        None
                    };
                    let mut slot_ui = ui.new_child(egui::UiBuilder::new().max_rect(slotted_rect));
                    let slot_out = render_note_pane(
                        &mut slot_ui,
                        &slot_id,
                        &mut slot_content,
                        slot_paper,
                        &self.settings,
                        &slot_theme,
                        &self.currency_rates,
                        &self.extensions,
                        slot_fm,
                        slot_am,
                        self.find_bar.open,
                        &mut self.secondary_pane,
                    );
                    if slot_out.focused {
                        self.active_pane_is_secondary = true;
                    }
                    if slot_out.content_changed {
                        self.slotted[slot_idx].content = slot_content.clone();
                    }
                    self.handle_pane_output(slot_out, &slot_id, &slot_content, now_secs);

                    // Antinote mint-green vertical accent stripe along right edge of Slotted pane
                    let stripe_rect = egui::Rect::from_min_max(
                        egui::Pos2::new(slotted_rect.right() - 3.0, slotted_rect.top()),
                        slotted_rect.max,
                    );
                    ui.painter().rect_filled(
                        stripe_rect,
                        CornerRadius::ZERO,
                        hex_to_color32(&slot_theme.accent5_main),
                    );

                    slot_anchor_rect = Some(slotted_rect);
                } else {
                    let canvas_rect = ui.available_rect_before_wrap();
                    let is_slotted = self.viewing_slotted;
                    let paper = if is_slotted {
                        self.settings
                            .slotted_paper_type
                            .unwrap_or(self.settings.paper_type)
                    } else {
                        self.settings.paper_type
                    };
                    let (note_id, mut note_content) = if is_slotted {
                        let idx = (self.active_slot.get() as usize)
                            .min(self.slotted.len().saturating_sub(1));
                        (self.slotted[idx].id.clone(), self.slotted[idx].content.clone())
                    } else {
                        let idx = self.ephemeral_idx.min(self.ephemeral.len() - 1);
                        (
                            self.ephemeral[idx].id.clone(),
                            self.ephemeral[idx].content.clone(),
                        )
                    };

                    let out = render_note_pane(
                        ui,
                        &note_id,
                        &mut note_content,
                        paper,
                        &self.settings,
                        &active_theme,
                        &self.currency_rates,
                        &self.extensions,
                        &find_matches,
                        active_match.as_ref(),
                        self.find_bar.open,
                        &mut self.primary_pane,
                    );
                    if out.content_changed {
                        if is_slotted {
                            let idx = (self.active_slot.get() as usize)
                                .min(self.slotted.len().saturating_sub(1));
                            self.slotted[idx].content = note_content.clone();
                        } else {
                            let idx = self.ephemeral_idx.min(self.ephemeral.len() - 1);
                            self.ephemeral[idx].content = note_content.clone();
                        }
                    }
                    self.handle_pane_output(out, &note_id, &note_content, now_secs);

                    if is_slotted {
                        slot_anchor_rect = Some(canvas_rect);
                    }
                }
            });

        // 11. Floating Top Hover Controls (invisible at rest, fade in on top-edge hover)
        let screen = ctx.screen_rect();
        let hover_pos = ctx.input(|i| i.pointer.hover_pos());
        let modal_open = self.is_modal_open();
        let mut settings_btn_rect: Option<egui::Rect> = None;

        let pointer_top = !modal_open
            && hover_pos.is_some_and(|p| p.y <= screen.top() + 50.0 && screen.contains(p));
        let dt = ctx.input(|i| i.stable_dt).clamp(0.0, 0.1);
        let top_target = if pointer_top { 1.0 } else { 0.0 };
        let top_step = if pointer_top { dt * 9.0 } else { dt * 6.0 };
        self.top_chrome_alpha = move_toward(self.top_chrome_alpha, top_target, top_step);
        if (self.top_chrome_alpha - top_target).abs() > 0.005 {
            ctx.request_repaint();
        }

        // Native drag region along top edge between floating button clusters
        if !modal_open {
            let drag_rect = egui::Rect::from_min_max(
                egui::Pos2::new(screen.left() + 150.0, screen.top()),
                egui::Pos2::new((screen.right() - 88.0).max(screen.left() + 160.0), screen.top() + 34.0),
            );
            egui::Area::new(egui::Id::new("rustnotes_window_drag_strip"))
                .fixed_pos(drag_rect.min)
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    let (_, drag_resp) =
                        ui.allocate_exact_size(drag_rect.size(), egui::Sense::click_and_drag());
                    if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    }
                });
        }

        if self.top_chrome_alpha > 0.02 {
            let alpha = self.top_chrome_alpha;
            // Left cluster next to traffic lights: Settings + Slotted toggle
            egui::Area::new(egui::Id::new("rustnotes_top_left_chrome"))
                .fixed_pos(egui::Pos2::new(screen.left() + 76.0, screen.top() + 5.0))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let settings_resp = paint_glass_circle_button(
                            ui,
                            "top_btn_settings",
                            self.active_overlay == ActiveOverlay::Settings,
                            alpha,
                            &active_theme,
                            "Settings (Cmd+,)",
                            paint_icon_sliders,
                        );
                        settings_btn_rect = Some(settings_resp.rect);
                        if settings_resp.clicked() {
                            self.toggle_overlay(ActiveOverlay::Settings);
                        }

                        if paint_glass_circle_button(
                            ui,
                            "top_btn_space",
                            self.viewing_slotted,
                            alpha,
                            &active_theme,
                            "Swap Ephemeral / Slotted (Cmd+T)",
                            paint_icon_planet,
                        )
                        .clicked()
                        {
                            self.swap_space();
                            self.slot_bar.touch(now_secs);
                        }
                    });
                });

            // Right cluster: New Note + Pin to Top
            egui::Area::new(egui::Id::new("rustnotes_top_right_chrome"))
                .fixed_pos(egui::Pos2::new(screen.right() - 74.0, screen.top() + 5.0))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if paint_glass_circle_button(
                            ui,
                            "top_btn_new_note",
                            false,
                            alpha,
                            &active_theme,
                            "New Note (Cmd+N)",
                            paint_icon_compose,
                        )
                        .clicked()
                        {
                            self.create_new_note_or_warn(now_secs);
                        }

                        if paint_glass_circle_button(
                            ui,
                            "top_btn_pin",
                            self.settings.pinned,
                            alpha,
                            &active_theme,
                            "Pin Window to Top (Cmd+P)",
                            paint_icon_pin,
                        )
                        .clicked()
                        {
                            self.settings.pinned = !self.settings.pinned;
                            self.save_settings();
                            let lvl = if self.settings.pinned {
                                WindowLevel::AlwaysOnTop
                            } else {
                                WindowLevel::Normal
                            };
                            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(lvl));
                            self.show_toast(
                                if self.settings.pinned { "Pinned on top" } else { "Unpinned" },
                                now_secs,
                            );
                        }
                    });
                });
        }

        // 12. Bottom Find & Replace bar (replaces bottom hover bar when open)
        if self.find_bar.open {
            let cur_content = self.current_focused_note().content.clone();
            let find_action = egui::TopBottomPanel::bottom("rustnotes_find_bar_panel")
                .frame(Frame::NONE)
                .show(ctx, |ui| {
                    render_find_bar(ui, &cur_content, &active_theme, &mut self.find_bar)
                })
                .inner;
            match find_action {
                FindBarAction::None => {}
                FindBarAction::Closed => {
                    self.primary_pane.request_focus = true;
                }
                FindBarAction::JumpTo(range) => {
                    let pane = if self.settings.split_screen && self.active_pane_is_secondary {
                        &mut self.secondary_pane
                    } else {
                        &mut self.primary_pane
                    };
                    pane.pending_cursor_placement = Some(CursorPlacement::Byte(range.start));
                }
                FindBarAction::ReplaceOne { range, replacement } => {
                    let note = self.current_focused_note_mut();
                    note.content = replace_one(&note.content, range, &replacement);
                    let id = note.id.clone();
                    let updated = note.content.clone();
                    self.persist_note_by_id(&id, &updated);
                    self.find_bar.recompute(&updated);
                }
                FindBarAction::ReplaceAll { query, replacement } => {
                    let note = self.current_focused_note_mut();
                    if let Ok((replaced, count)) =
                        replace_all(&note.content, &query, &replacement)
                    {
                        note.content = replaced;
                        let id = note.id.clone();
                        let updated = note.content.clone();
                        self.persist_note_by_id(&id, &updated);
                        self.find_bar.recompute(&updated);
                        self.show_toast(format!("Replaced {count} match(es)"), now_secs);
                    }
                }
            }
        }

        // 13. Floating Bottom Hover Glass Bar (Ephemeral single-pane mode) & subtle corner dot
        let show_ephemeral_bottom =
            !self.viewing_slotted && !self.settings.split_screen && !self.find_bar.open;
        let pointer_bottom = show_ephemeral_bottom
            && !modal_open
            && (self.active_overlay == ActiveOverlay::Export
                || hover_pos.is_some_and(|p| p.y >= screen.bottom() - 56.0 && screen.contains(p)));
        let bottom_target = if pointer_bottom { 1.0 } else { 0.0 };
        let bottom_step = if pointer_bottom { dt * 9.0 } else { dt * 6.0 };
        self.bottom_chrome_alpha = move_toward(self.bottom_chrome_alpha, bottom_target, bottom_step);
        if (self.bottom_chrome_alpha - bottom_target).abs() > 0.005 {
            ctx.request_repaint();
        }
        let mut export_btn_rect: Option<egui::Rect> = None;

        if show_ephemeral_bottom {
            // Subtle bottom-right dot indicator when bottom bar is hidden
            if self.bottom_chrome_alpha < 0.25 && self.settings.show_note_count {
                let dot_alpha = ((1.0 - self.bottom_chrome_alpha * 4.0).clamp(0.0, 1.0) * 230.0) as u8;
                let dot_base = hex_to_color32(&active_theme.type_highlight);
                let dot_color = Color32::from_rgba_unmultiplied(
                    dot_base.r(),
                    dot_base.g(),
                    dot_base.b(),
                    dot_alpha,
                );
                egui::Area::new(egui::Id::new("rustnotes_corner_dot"))
                    .fixed_pos(egui::Pos2::new(screen.right() - 22.0, screen.bottom() - 22.0))
                    .order(egui::Order::Foreground)
                    .interactable(false)
                    .show(ctx, |ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                        ui.painter().circle_filled(r.center(), 2.4, dot_color);
                    });
            }

            if self.bottom_chrome_alpha > 0.02 {
                let alpha = self.bottom_chrome_alpha;
                let bar_w = (screen.width() - 24.0).max(260.0);
                let bar_h = 40.0;
                let bar_pos = egui::Pos2::new(screen.left() + 12.0, screen.bottom() - bar_h - 10.0);
                let bar_fill = if active_theme.is_dark_theme {
                    Color32::from_rgba_unmultiplied(56, 61, 61, (230.0 * alpha) as u8)
                } else {
                    hex_to_color32_alpha(&active_theme.background_fade, (238.0 * alpha) as u8)
                };
                let bar_stroke = if active_theme.is_dark_theme {
                    Color32::from_rgba_unmultiplied(255, 255, 255, (36.0 * alpha) as u8)
                } else {
                    hex_to_color32_alpha(&active_theme.type_hyper_light, (210.0 * alpha) as u8)
                };

                egui::Area::new(egui::Id::new("rustnotes_bottom_hover_bar"))
                    .fixed_pos(bar_pos)
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        Frame::new()
                            .fill(bar_fill)
                            .stroke(Stroke::new(1.0_f32, bar_stroke))
                            .corner_radius(CornerRadius::same(20))
                            .inner_margin(Margin::symmetric(6, 5))
                            .show(ui, |ui| {
                                ui.set_min_size(Vec2::new(bar_w - 12.0, bar_h - 10.0));
                                ui.set_max_size(Vec2::new(bar_w - 12.0, bar_h - 10.0));

                                let rect = ui.max_rect();
                                // Center date label
                                let date_str = self
                                    .current_ephemeral()
                                    .updated_at
                                    .with_timezone(&Local)
                                    .format("%b %-d, %Y")
                                    .to_string();
                                let date_c = Color32::from_rgba_unmultiplied(
                                    fg_subtle.r(),
                                    fg_subtle.g(),
                                    fg_subtle.b(),
                                    (210.0 * alpha) as u8,
                                );
                                ui.painter().text(
                                    rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    date_str,
                                    egui::FontId::proportional(11.5),
                                    date_c,
                                );

                                ui.horizontal_centered(|ui| {
                                    // Left: Trash (click deletes, right-click opens The Void)
                                    let trash_resp = paint_glass_circle_button(
                                        ui,
                                        "bot_btn_trash",
                                        false,
                                        alpha,
                                        &active_theme,
                                        "Delete Note (Cmd+D) · Right-click for The Void",
                                        paint_icon_trash,
                                    );
                                    if trash_resp.clicked() {
                                        let id = self.current_ephemeral().id.clone();
                                        if self.settings.suppress_delete_warning {
                                            self.delete_ephemeral_note(&id);
                                            self.show_toast("Moved note to The Void", now_secs);
                                        } else {
                                            self.open_overlay(ActiveOverlay::ConfirmDelete(id));
                                        }
                                    }
                                    if trash_resp.secondary_clicked() {
                                        self.open_overlay(ActiveOverlay::Void);
                                    }

                                    // Optional running Timer or AutoPaste badge
                                    if self.timer.status() != TimerStatus::Idle {
                                        ui.add_space(6.0);
                                        render_timer_pill(ui, &mut self.timer, &active_theme, &mut self.timer_ui);
                                    }
                                    if self.autopaste.active {
                                        ui.add_space(6.0);
                                        let blink = ((now_secs * 2.5) as i64) % 2 == 0;
                                        let badge_bg = if blink {
                                            accent1
                                        } else {
                                            hex_to_color32(&active_theme.accent1_secondary)
                                        };
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("AutoPaste")
                                                        .size(10.5)
                                                        .strong()
                                                        .color(hex_to_color32(&active_theme.type_reverse)),
                                                )
                                                .fill(badge_bg)
                                                .corner_radius(CornerRadius::same(10)),
                                            )
                                            .on_hover_text("Click to stop AutoPaste")
                                            .clicked()
                                        {
                                            self.autopaste.stop();
                                            self.show_toast("AutoPaste stopped", now_secs);
                                        }
                                    }

                                    // Right cluster matching Antinote's 4 circular icons: Export, Split, Next, Prev
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;

                                        let export_resp = paint_glass_circle_button(
                                            ui,
                                            "bot_btn_export",
                                            self.active_overlay == ActiveOverlay::Export,
                                            alpha,
                                            &active_theme,
                                            "Export & Actions",
                                            paint_icon_export,
                                        );
                                        export_btn_rect = Some(export_resp.rect);
                                        if export_resp.clicked() {
                                            self.toggle_overlay(ActiveOverlay::Export);
                                        }

                                        if paint_glass_circle_button(
                                            ui,
                                            "bot_btn_split",
                                            self.settings.split_screen,
                                            alpha,
                                            &active_theme,
                                            "Toggle Split Screen (Cmd+Shift+T)",
                                            paint_icon_split,
                                        )
                                        .clicked()
                                        {
                                            self.toggle_split_screen();
                                            self.slot_bar.touch(now_secs);
                                        }

                                        if paint_glass_circle_button(
                                            ui,
                                            "bot_btn_next",
                                            false,
                                            alpha,
                                            &active_theme,
                                            "Older Note (Cmd+])",
                                            paint_icon_next_note,
                                        )
                                        .clicked()
                                        {
                                            self.step_older();
                                        }

                                        if paint_glass_circle_button(
                                            ui,
                                            "bot_btn_prev",
                                            false,
                                            alpha,
                                            &active_theme,
                                            "Newer / New Note (Cmd+[)",
                                            paint_icon_prev_note,
                                        )
                                        .clicked()
                                        {
                                            self.step_newer_or_create();
                                        }
                                    });
                                });
                            });
                    });
            }
        }

        if self.active_overlay == ActiveOverlay::Export {
            let opened_this_frame = self.overlay_opened_this_frame;
            let menu_w = 186.0;
            let popup_id = egui::Id::new("rustnotes_export_popup");
            let est_h = ctx
                .memory(|m| m.area_rect(popup_id))
                .map_or(310.0, |r| r.height().max(260.0));
            let anchor_bottom = export_btn_rect.map_or(screen.bottom() - 56.0, |r| r.top() - 8.0);
            let menu_pos = egui::Pos2::new(
                (screen.right() - menu_w - 14.0).max(screen.left() + 12.0),
                (anchor_bottom - est_h).max(screen.top() + 16.0),
            );
            let menu_resp = egui::Area::new(popup_id)
                .fixed_pos(menu_pos)
                .order(egui::Order::Tooltip)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(if active_theme.is_dark_theme {
                            Color32::from_rgb(44, 48, 49)
                        } else {
                            hex_to_color32(&active_theme.background_fade)
                        })
                        .stroke(Stroke::new(1.0_f32, hairline))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(6))
                        .shadow(egui::Shadow {
                            offset: [0, 6],
                            blur: 18,
                            spread: 0,
                            color: Color32::from_black_alpha(90),
                        })
                        .show(ui, |ui| {
                            ui.set_width(menu_w);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                if menu_row(ui, "Export .txt", fg_main) {
                                    self.export_current_note(ExportDestination::PlainText, now_secs);
                                    self.close_overlay();
                                }
                                if menu_row(ui, "Export .md", fg_main) {
                                    self.export_current_note(ExportDestination::Markdown, now_secs);
                                    self.close_overlay();
                                }
                                if menu_row(ui, "Export .pdf", fg_main) {
                                    self.export_current_note(ExportDestination::Pdf, now_secs);
                                    self.close_overlay();
                                }
                                ui.separator();
                                if menu_row(ui, "Send to Obsidian", fg_main) {
                                    self.export_current_note(ExportDestination::Obsidian, now_secs);
                                    self.close_overlay();
                                }
                                if menu_row(ui, "Send to Bear", fg_main) {
                                    self.export_current_note(ExportDestination::Bear, now_secs);
                                    self.close_overlay();
                                }
                                if menu_row(ui, "Custom URL Scheme", fg_main) {
                                    self.export_current_note(ExportDestination::CustomUrl, now_secs);
                                    self.close_overlay();
                                }
                                ui.separator();
                                if menu_row(ui, "OCR Clipboard Image", fg_main) {
                                    self.run_ocr_from_clipboard(now_secs);
                                    self.close_overlay();
                                }
                                if menu_row(ui, "Export All (.zip)", fg_main) {
                                    self.export_all_zip(now_secs);
                                    self.close_overlay();
                                }
                                ui.separator();
                                if menu_row(ui, "Search All Notes (Cmd+F)", fg_main) {
                                    self.open_overlay(ActiveOverlay::Search);
                                }
                                if menu_row(ui, "Recover from The Void...", fg_main) {
                                    self.open_overlay(ActiveOverlay::Void);
                                }
                            });
                        });
                });
            if self.active_overlay == ActiveOverlay::Export {
                self.overlay_opened_this_frame = false;
                if ctx.input(|i| i.key_pressed(Key::Escape))
                    || (!opened_this_frame
                        && pointer_pressed_outside(ctx, menu_resp.response.rect, export_btn_rect))
                {
                    self.close_overlay();
                    ctx.request_repaint();
                }
            }
        }

        // Floating Toast Pill (centered near bottom, matching Antinote)
        if let Some((msg, shown_at)) = &self.toast {
            let elapsed = (now_secs - shown_at).max(0.0);
            let fade_out = if elapsed > 1.9 {
                (1.0 - ((elapsed - 1.9) / 0.5) as f32).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let toast_y_offset = if slot_anchor_rect.is_some() { -64.0 } else { -24.0 };
            egui::Area::new(egui::Id::new("rustnotes_toast_pill"))
                .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, toast_y_offset))
                .order(egui::Order::Tooltip)
                .interactable(false)
                .show(ctx, |ui| {
                    let pill_fill = if active_theme.is_dark_theme {
                        Color32::from_rgba_unmultiplied(150, 152, 148, (220.0 * fade_out) as u8)
                    } else {
                        Color32::from_rgba_unmultiplied(45, 45, 45, (225.0 * fade_out) as u8)
                    };
                    let pill_fg = if active_theme.is_dark_theme {
                        Color32::from_rgba_unmultiplied(22, 24, 24, (245.0 * fade_out) as u8)
                    } else {
                        Color32::from_rgba_unmultiplied(245, 245, 245, (245.0 * fade_out) as u8)
                    };
                    let pill_stroke = Color32::from_rgba_unmultiplied(255, 255, 255, (70.0 * fade_out) as u8);
                    Frame::new()
                        .fill(pill_fill)
                        .stroke(Stroke::new(1.0_f32, pill_stroke))
                        .corner_radius(CornerRadius::same(13))
                        .inner_margin(Margin::symmetric(14, 5))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(msg)
                                    .font(egui::FontId::monospace(11.5))
                                    .color(pill_fg),
                            );
                        });
                });
        }

        if !self.is_modal_open() {
            if let Some(anchor) = slot_anchor_rect {
                if let Some(chosen) = render_slot_bar(
                    ctx,
                    anchor,
                    self.active_slot,
                    &self.slotted,
                    &self.settings,
                    &active_theme,
                    &mut self.slot_bar,
                ) {
                    self.active_slot = chosen;
                }
            }
        }

        if self.active_overlay == ActiveOverlay::Settings {
            let opened_this_frame = self.overlay_opened_this_frame;
            let (settings_actions, closed) = render_settings_window(
                ctx,
                &mut self.settings_ui,
                SettingsRenderCtx {
                    settings: &mut self.settings,
                    themes: &self.themes,
                    extensions: &self.extensions,
                    data_dir: &self.data_dir,
                    active_theme: &active_theme,
                    dismiss: OverlayDismissCtx {
                        opened_this_frame,
                        had_popup_open,
                        trigger_rect: settings_btn_rect,
                    },
                },
            );
            self.overlay_opened_this_frame = false;
            for act in settings_actions {
                match act {
                    SettingsAction::SettingsChanged => {
                        self.save_settings();
                        self.applied_theme_key = None;
                    }
                    SettingsAction::RefreshCurrencyRates => {
                        match fetch_daily_rates(&self.settings) {
                            Ok(rates) => {
                                let now_utc = Utc::now();
                                let count = rates.len();
                                let _ = self.store.save_currency_rates(&rates, now_utc);
                                self.currency_rates = rates;
                                self.currency_updated_at = Some(now_utc);
                                self.settings_ui.currency_status =
                                    Some(format!("Updated {count} rates"));
                                self.show_toast(
                                    format!("Refreshed {count} currency rates"),
                                    now_secs,
                                );
                            }
                            Err(err) => {
                                self.settings_ui.currency_status = Some(err.to_string());
                            }
                        }
                    }
                    SettingsAction::SaveCustomTheme(palette) => {
                        match self.themes.save_custom_theme(palette.clone()) {
                            Ok(path) => {
                                if palette.is_dark_theme {
                                    self.settings.dark_theme = palette.name.clone();
                                } else {
                                    self.settings.light_theme = palette.name.clone();
                                }
                                self.save_settings();
                                self.applied_theme_key = None;
                                self.show_toast(
                                    format!("Saved theme to {}", path.display()),
                                    now_secs,
                                );
                            }
                            Err(err) => {
                                self.show_toast(format!("Theme save failed: {err}"), now_secs)
                            }
                        }
                    }
                    SettingsAction::ReloadCustomThemes => {
                        let warnings = self.themes.reload_custom_themes();
                        self.applied_theme_key = None;
                        if warnings.is_empty() {
                            self.show_toast("Reloaded custom themes", now_secs);
                        } else {
                            self.show_toast(
                                format!("Reloaded with {} warning(s)", warnings.len()),
                                now_secs,
                            );
                        }
                    }
                    SettingsAction::BulkDeleteOlderThanDays(days) => {
                        let cutoff = Utc::now() - ChronoDuration::days(days as i64);
                        if let Ok(n) = self.store.expire_unmodified_before(cutoff) {
                            self.reload_notes();
                            self.show_toast(
                                format!("Moved {n} old note(s) to The Void"),
                                now_secs,
                            );
                        }
                    }
                    SettingsAction::OpenVoid => {
                        self.open_overlay(ActiveOverlay::Void);
                    }
                    SettingsAction::EmptyVoid => {
                        if let Ok(n) = self.store.empty_void() {
                            self.void_notes_cache.clear();
                            self.show_toast(
                                format!("Emptied {n} note(s) from The Void"),
                                now_secs,
                            );
                        }
                    }
                    SettingsAction::BackupNow => {
                        if let Some(db_path) = self.store.db_path().map(Path::to_path_buf) {
                            let backup_dir = self.data_dir.join("backups");
                            match create_backup(
                                &db_path,
                                &backup_dir,
                                self.settings.clamped_backups_to_keep(),
                            ) {
                                Ok(path) => {
                                    self.last_backup_at = Some(Utc::now());
                                    self.settings_ui.backups =
                                        list_backups(&backup_dir).unwrap_or_default();
                                    self.show_toast(
                                        format!(
                                            "Backup created: {}",
                                            path.file_name()
                                                .and_then(|n| n.to_str())
                                                .unwrap_or("backup")
                                        ),
                                        now_secs,
                                    );
                                }
                                Err(err) => {
                                    self.show_toast(format!("Backup failed: {err}"), now_secs)
                                }
                            }
                        }
                    }
                    SettingsAction::RestoreBackup(backup_path) => {
                        if let Some(db_path) = self.store.db_path().map(Path::to_path_buf) {
                            let backup_dir = self.data_dir.join("backups");
                            match restore_backup(
                                &backup_path,
                                &db_path,
                                &backup_dir,
                                self.settings.clamped_backups_to_keep(),
                            ) {
                                Ok(_) => {
                                    if let Ok(new_store) = NoteStore::open(&db_path) {
                                        self.store = new_store;
                                        self.reload_notes();
                                        self.settings_ui.backups =
                                            list_backups(&backup_dir).unwrap_or_default();
                                        self.show_toast("Restored database from backup", now_secs);
                                    }
                                }
                                Err(err) => {
                                    self.show_toast(format!("Restore failed: {err}"), now_secs)
                                }
                            }
                        }
                    }
                    SettingsAction::OpenFolder(path) => {
                        let _ = std::fs::create_dir_all(&path);
                        open_external_target(path.as_os_str());
                    }
                    SettingsAction::ReloadExtensions => {
                        self.extensions.reload();
                        self.show_toast("Reloaded extensions", now_secs);
                    }
                    SettingsAction::ExportNote(dest) => self.export_current_note(dest, now_secs),
                    SettingsAction::ExportAllZip => self.export_all_zip(now_secs),
                    SettingsAction::CopyText { text, label } => {
                        copy_to_clipboard(&text);
                        self.show_toast(format!("Copied {label}"), now_secs);
                    }
                }
            }
            if closed && self.active_overlay == ActiveOverlay::Settings {
                self.close_overlay();
                ctx.request_repaint();
            }
        }

        if self.active_overlay == ActiveOverlay::Search {
            let opened_this_frame = self.overlay_opened_this_frame;
            let (search_action, closed) = render_search_pane(
                ctx,
                &self.ephemeral,
                &self.slotted,
                &self.settings,
                &active_theme,
                &mut self.search_pane,
                opened_this_frame,
            );
            self.overlay_opened_this_frame = false;
            match search_action {
                SearchPaneAction::None => {}
                SearchPaneAction::OpenNote(id) => self.open_note_by_id(&id),
                SearchPaneAction::CreateFromQuery(text) => {
                    if let Ok(note) = self.store.create_ephemeral(&text) {
                        self.reload_notes();
                        self.open_note_by_id(&note.id);
                    }
                }
                SearchPaneAction::PromoteNote(id) => {
                    if self.store.promote_to_front(&id).unwrap_or(false) {
                        self.reload_notes();
                        self.show_toast("Promoted note to front", now_secs);
                    }
                }
                SearchPaneAction::DeleteNote(id) => {
                    self.delete_ephemeral_note(&id);
                    self.show_toast("Moved note to The Void", now_secs);
                }
                SearchPaneAction::PromoteSelected(ids) => {
                    if let Ok(n) = self.store.promote_many_to_front(&ids) {
                        self.reload_notes();
                        self.show_toast(format!("Promoted {n} note(s)"), now_secs);
                    }
                }
                SearchPaneAction::DeleteSelected(ids) => {
                    if let Ok(n) = self.store.delete_many_to_void(&ids) {
                        self.reload_notes();
                        self.show_toast(format!("Moved {n} note(s) to The Void"), now_secs);
                    }
                }
                SearchPaneAction::ReorderEphemeral(ordered) => {
                    if self.store.reorder_ephemeral(&ordered).is_ok() {
                        self.reload_notes();
                    }
                }
                SearchPaneAction::ToggleCardView => {
                    self.settings.search_card_view = !self.settings.search_card_view;
                    self.save_settings();
                }
            }
            if closed && self.active_overlay == ActiveOverlay::Search {
                self.close_overlay();
                ctx.request_repaint();
            }
        }

        if self.active_overlay == ActiveOverlay::Void {
            let opened_this_frame = self.overlay_opened_this_frame;
            let (void_action, closed) = render_void_modal(
                ctx,
                &self.void_notes_cache,
                &active_theme,
                &mut self.void_modal,
                opened_this_frame,
            );
            self.overlay_opened_this_frame = false;
            match void_action {
                VoidModalAction::None => {}
                VoidModalAction::Restore(id) => {
                    if let Ok(Some(restored)) = self.store.restore_from_void(&id) {
                        self.reload_notes();
                        self.open_note_by_id(&restored.id);
                        self.show_toast("Restored note from The Void", now_secs);
                    }
                }
                VoidModalAction::Destroy(id) => {
                    if self.store.destroy_from_void(&id).unwrap_or(false) {
                        self.void_notes_cache = self.store.list_void().unwrap_or_default();
                        self.show_toast("Permanently destroyed note", now_secs);
                    }
                }
                VoidModalAction::EmptyAll => {
                    if let Ok(n) = self.store.empty_void() {
                        self.void_notes_cache.clear();
                        self.show_toast(format!("Emptied {n} note(s) from The Void"), now_secs);
                    }
                }
            }
            if closed && self.active_overlay == ActiveOverlay::Void {
                self.close_overlay();
                ctx.request_repaint();
            }
        }

        if let ActiveOverlay::ConfirmDelete(pending_id) = self.active_overlay.clone() {
            let opened_this_frame = self.overlay_opened_this_frame;
            let mut suppress = self.settings.suppress_delete_warning;
            egui::Area::new(egui::Id::new("rustnotes_delete_scrim"))
                .fixed_pos(screen.min)
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    let (r, _) =
                        ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag());
                    ui.painter()
                        .rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha(120));
                });

            let dialog_resp = egui::Area::new(egui::Id::new("rustnotes_delete_dialog"))
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .order(egui::Order::Tooltip)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(if active_theme.is_dark_theme {
                            Color32::from_rgb(38, 40, 41)
                        } else {
                            hex_to_color32(&active_theme.background)
                        })
                        .stroke(Stroke::new(1.0_f32, hairline))
                        .corner_radius(CornerRadius::same(14))
                        .inner_margin(Margin::same(20))
                        .shadow(egui::Shadow {
                            offset: [0, 12],
                            blur: 32,
                            spread: 0,
                            color: Color32::from_black_alpha(110),
                        })
                        .show(ui, |ui| {
                            ui.set_width(260.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new("Delete Note").size(15.0).strong().color(fg_main),
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("Impermanence will set you free.")
                                        .size(12.5)
                                        .color(fg_subtle),
                                );
                                ui.add_space(12.0);
                                if ui.checkbox(&mut suppress, "Don't ask again.").changed() {
                                    self.settings.suppress_delete_warning = suppress;
                                    self.save_settings();
                                }
                                ui.add_space(14.0);
                                ui.horizontal(|ui| {
                                    let btn_w = 124.0;
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Cancel").size(12.5).color(fg_main),
                                            )
                                            .fill(if active_theme.is_dark_theme {
                                                Color32::from_rgb(58, 60, 62)
                                            } else {
                                                hex_to_color32(&active_theme.background_fade)
                                            })
                                            .corner_radius(CornerRadius::same(8))
                                            .min_size(Vec2::new(btn_w, 30.0)),
                                        )
                                        .clicked()
                                    {
                                        self.close_overlay();
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Send to The Void")
                                                    .size(12.5)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(Color32::from_rgb(10, 132, 255))
                                            .corner_radius(CornerRadius::same(8))
                                            .min_size(Vec2::new(btn_w, 30.0)),
                                        )
                                        .clicked()
                                    {
                                        self.delete_ephemeral_note(&pending_id);
                                        self.close_overlay();
                                        self.show_toast("Sent to The Void", now_secs);
                                    }
                                });
                            });
                        });
                });
            self.overlay_opened_this_frame = false;
            if matches!(self.active_overlay, ActiveOverlay::ConfirmDelete(_))
                && (ctx.input(|i| i.key_pressed(Key::Escape))
                    || (!opened_this_frame
                        && pointer_pressed_outside(ctx, dialog_resp.response.rect, None)))
            {
                self.close_overlay();
                ctx.request_repaint();
            }
        }
    }
}

fn move_toward(current: f32, target: f32, max_delta: f32) -> f32 {
    if (target - current).abs() <= max_delta {
        target
    } else if target > current {
        current + max_delta
    } else {
        current - max_delta
    }
}

fn menu_row(ui: &mut egui::Ui, label: &str, fg: Color32) -> bool {
    ui.add(
        egui::Button::new(RichText::new(label).size(12.5).color(fg))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(ui.available_width(), 24.0)),
    )
    .clicked()
}

fn paint_glass_circle_button(
    ui: &mut egui::Ui,
    id_salt: &str,
    active: bool,
    alpha: f32,
    theme: &ThemePalette,
    tooltip: &str,
    draw_icon: fn(&egui::Painter, egui::Pos2, Color32),
) -> egui::Response {
    let size = Vec2::splat(28.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let hovered = resp.hovered();

    let (fill, rim, icon_c) = if active {
        let hi = hex_to_color32(&theme.type_highlight);
        let fill_c = Color32::from_rgba_unmultiplied(hi.r(), hi.g(), hi.b(), (62.0 * alpha) as u8);
        let rim_c = Color32::from_rgba_unmultiplied(hi.r(), hi.g(), hi.b(), (180.0 * alpha) as u8);
        let ic = Color32::from_rgba_unmultiplied(hi.r(), hi.g(), hi.b(), (245.0 * alpha) as u8);
        (fill_c, rim_c, ic)
    } else if theme.is_dark_theme {
        let base_a = if hovered { 215.0 } else { 175.0 };
        let fill_c = Color32::from_rgba_unmultiplied(72, 77, 77, (base_a * alpha) as u8);
        let rim_c = Color32::from_rgba_unmultiplied(
            255,
            255,
            255,
            (if hovered { 75.0 } else { 40.0 } * alpha) as u8,
        );
        let ic = Color32::from_rgba_unmultiplied(
            232,
            236,
            238,
            (if hovered { 245.0 } else { 195.0 } * alpha) as u8,
        );
        (fill_c, rim_c, ic)
    } else {
        let bg = hex_to_color32(&theme.background_fade);
        let fg = hex_to_color32(&theme.type_main);
        let br = hex_to_color32(&theme.type_hyper_light);
        let fill_c = Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), (230.0 * alpha) as u8);
        let rim_c = Color32::from_rgba_unmultiplied(br.r(), br.g(), br.b(), (210.0 * alpha) as u8);
        let ic = Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), (215.0 * alpha) as u8);
        (fill_c, rim_c, ic)
    };

    let painter = ui.painter();
    let c = rect.center();
    let r = size.x * 0.5;
    painter.circle_filled(c, r, fill);
    painter.circle_stroke(c, r - 0.5, Stroke::new(1.0_f32, rim));
    draw_icon(painter, c, icon_c);
    let _ = id_salt;
    resp.on_hover_text(tooltip)
}

fn paint_icon_sliders(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let st = Stroke::new(1.25_f32, color);
    for (dy, knob_x) in [(-4.0, -2.5), (0.0, 2.5), (4.0, -1.0)] {
        let y = c.y + dy;
        p.line_segment([egui::Pos2::new(c.x - 6.0, y), egui::Pos2::new(c.x + 6.0, y)], st);
        p.circle_filled(egui::Pos2::new(c.x + knob_x, y), 1.9, color);
    }
}

fn paint_icon_planet(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let st = Stroke::new(1.25_f32, color);
    p.circle_stroke(c, 4.3, st);
    p.line_segment(
        [
            egui::Pos2::new(c.x - 7.0, c.y + 3.2),
            egui::Pos2::new(c.x + 7.0, c.y - 3.2),
        ],
        st,
    );
}

fn paint_icon_compose(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let st = Stroke::new(1.25_f32, color);
    let r = egui::Rect::from_center_size(egui::Pos2::new(c.x - 0.5, c.y + 0.5), Vec2::splat(11.0));
    p.line_segment([r.left_top(), r.left_bottom()], st);
    p.line_segment([r.left_bottom(), r.right_bottom()], st);
    p.line_segment([r.right_bottom(), egui::Pos2::new(r.right(), r.center().y)], st);
    p.line_segment([r.left_top(), egui::Pos2::new(r.center().x, r.top())], st);
    p.line_segment(
        [
            egui::Pos2::new(c.x - 1.5, c.y + 1.5),
            egui::Pos2::new(c.x + 5.8, c.y - 5.8),
        ],
        Stroke::new(1.4_f32, color),
    );
}

fn paint_icon_pin(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let st = Stroke::new(1.25_f32, color);
    p.circle_stroke(egui::Pos2::new(c.x, c.y - 3.2), 2.8, st);
    p.line_segment(
        [
            egui::Pos2::new(c.x, c.y - 0.4),
            egui::Pos2::new(c.x, c.y + 6.2),
        ],
        st,
    );
    p.line_segment(
        [
            egui::Pos2::new(c.x - 3.2, c.y + 1.5),
            egui::Pos2::new(c.x + 3.2, c.y + 1.5),
        ],
        st,
    );
}

fn paint_icon_trash(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let st = Stroke::new(1.2_f32, color);
    p.line_segment(
        [
            egui::Pos2::new(c.x - 5.5, c.y - 3.5),
            egui::Pos2::new(c.x + 5.5, c.y - 3.5),
        ],
        st,
    );
    p.line_segment(
        [
            egui::Pos2::new(c.x - 2.0, c.y - 5.5),
            egui::Pos2::new(c.x + 2.0, c.y - 5.5),
        ],
        st,
    );
    let body = egui::Rect::from_min_max(
        egui::Pos2::new(c.x - 4.2, c.y - 3.2),
        egui::Pos2::new(c.x + 4.2, c.y + 5.5),
    );
    p.rect_stroke(body, CornerRadius::same(1), st, egui::StrokeKind::Inside);
    p.line_segment(
        [
            egui::Pos2::new(c.x - 1.5, c.y - 1.2),
            egui::Pos2::new(c.x - 1.5, c.y + 3.6),
        ],
        Stroke::new(1.0_f32, color),
    );
    p.line_segment(
        [
            egui::Pos2::new(c.x + 1.5, c.y - 1.2),
            egui::Pos2::new(c.x + 1.5, c.y + 3.6),
        ],
        Stroke::new(1.0_f32, color),
    );
}

fn paint_icon_prev_note(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let st = Stroke::new(1.25_f32, color);
    p.line_segment(
        [
            egui::Pos2::new(c.x - 4.2, c.y - 4.5),
            egui::Pos2::new(c.x - 4.2, c.y + 4.5),
        ],
        st,
    );
    let pts = vec![
        egui::Pos2::new(c.x + 4.2, c.y - 4.0),
        egui::Pos2::new(c.x - 1.8, c.y),
        egui::Pos2::new(c.x + 4.2, c.y + 4.0),
    ];
    p.add(egui::Shape::closed_line(pts, st));
}

fn paint_icon_next_note(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let st = Stroke::new(1.25_f32, color);
    p.line_segment(
        [
            egui::Pos2::new(c.x + 4.2, c.y - 4.5),
            egui::Pos2::new(c.x + 4.2, c.y + 4.5),
        ],
        st,
    );
    let pts = vec![
        egui::Pos2::new(c.x - 4.2, c.y - 4.0),
        egui::Pos2::new(c.x + 1.8, c.y),
        egui::Pos2::new(c.x - 4.2, c.y + 4.0),
    ];
    p.add(egui::Shape::closed_line(pts, st));
}

fn paint_icon_split(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let st = Stroke::new(1.2_f32, color);
    let box_r = egui::Rect::from_center_size(c, Vec2::new(11.0, 10.0));
    p.rect_stroke(box_r, CornerRadius::same(2), st, egui::StrokeKind::Inside);
    p.line_segment(
        [
            egui::Pos2::new(box_r.left(), c.y),
            egui::Pos2::new(box_r.right(), c.y),
        ],
        st,
    );
}

fn paint_icon_export(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    let st = Stroke::new(1.25_f32, color);
    let r = egui::Rect::from_min_max(
        egui::Pos2::new(c.x - 5.0, c.y - 1.5),
        egui::Pos2::new(c.x + 5.0, c.y + 5.5),
    );
    p.line_segment([r.left_top(), r.left_bottom()], st);
    p.line_segment([r.left_bottom(), r.right_bottom()], st);
    p.line_segment([r.right_bottom(), r.right_top()], st);
    p.line_segment(
        [
            egui::Pos2::new(c.x, c.y + 2.0),
            egui::Pos2::new(c.x, c.y - 5.5),
        ],
        st,
    );
    p.line_segment(
        [
            egui::Pos2::new(c.x - 3.0, c.y - 2.5),
            egui::Pos2::new(c.x, c.y - 5.5),
        ],
        st,
    );
    p.line_segment(
        [
            egui::Pos2::new(c.x + 3.0, c.y - 2.5),
            egui::Pos2::new(c.x, c.y - 5.5),
        ],
        st,
    );
}

pub fn apply_stationery_visuals(
    ctx: &egui::Context,
    theme: &ThemePalette,
    settings: &Settings,
) {
    let mut visuals = if theme.is_dark_theme {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    let bg = hex_to_color32(&theme.background);
    let fade = hex_to_color32(&theme.background_fade);
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let border = hex_to_color32(&theme.type_hyper_light);
    let focus_accent = hex_to_color32(&theme.accent2_main);
    let sel_bg = hex_to_color32_alpha(&theme.accent2_main, 68);

    let panel_alpha = if settings.translucent_mode {
        (settings.translucency_opacity.clamp(0.25, 1.0) * 255.0) as u8
    } else {
        255
    };
    visuals.panel_fill = Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), panel_alpha);
    visuals.window_fill = bg;
    visuals.extreme_bg_color = fade;
    visuals.faint_bg_color = fade;
    visuals.override_text_color = Some(fg);
    visuals.window_stroke = Stroke::new(1.0_f32, border);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.selection.bg_fill = sel_bg;
    visuals.selection.stroke = Stroke::new(1.0_f32, focus_accent);

    visuals.widgets.noninteractive.bg_fill = fade;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, fg);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, border);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = fade;
    visuals.widgets.inactive.weak_bg_fill = fade;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, fg);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, border);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);

    visuals.widgets.hovered.bg_fill = hex_to_color32(&theme.accent1_tertiary);
    visuals.widgets.hovered.weak_bg_fill = hex_to_color32(&theme.accent1_tertiary);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, fg);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, focus_accent);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);

    visuals.widgets.active.bg_fill = focus_accent;
    visuals.widgets.active.weak_bg_fill = focus_accent;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, hex_to_color32(&theme.type_reverse));
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, focus_accent);
    visuals.widgets.active.corner_radius = CornerRadius::same(7);

    visuals.hyperlink_color = focus_accent;
    visuals.warn_fg_color = hex_to_color32(&theme.accent5_main);
    visuals.error_fg_color = hex_to_color32(&theme.accent1_main);
    visuals.text_cursor.stroke = Stroke::new(1.5_f32, hex_to_color32(&theme.type_highlight));

    let mut style = (*ctx.style()).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(7.0, 5.0);
    style.spacing.button_padding = Vec2::new(7.0, 3.0);
    style.interaction.tooltip_delay = 0.35;
    let _ = subtle;
    ctx.set_style(style);
}

fn copy_to_clipboard(text: &str) {
    if let Ok(mut cb) = arboard::Clipboard::new() {
        let _ = cb.set_text(text.to_owned());
    }
}

fn open_external_target(target: &std::ffi::OsStr) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(target).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = Command::new("xdg-open").arg(target).spawn();
    #[cfg(target_os = "windows")]
    let _ = Command::new("cmd").args(["/C", "start", ""]).arg(target).spawn();
}

fn open_external_url(url: &str) {
    open_external_target(std::ffi::OsStr::new(url));
}

/// Seed showcase AntiNote demo notes if the store only contains the initial blank ephemeral note.
pub fn seed_demo_notes_if_fresh(store: &NoteStore) {
    let Ok(existing) = store.list_ephemeral() else {
        return;
    };
    if existing.len() > 1 || (existing.len() == 1 && !existing[0].is_empty()) {
        return;
    }

    let samples = [
        "code: rs\n// Quick Rust snippet\nfn greet(name: &str) -> String {\n    let count = 42;\n    format!(\"Hello, {name}! ({count})\")\n}",
        "sum: Weekend Groceries\nMatcha powder 18.50\nRamen broth 12.25\nOnigiri x 3 = 3 * 3.50 =\nFresh strawberries 6.75",
        "list: Today's Stationery Tasks\n- [ ] Brew pour-over coffee\n- [x] Try slash menu with / on line 1\n- [ ] Run ::today or ::uuid extension\n- [ ] Press Ctrl+T to peek at Planet slots",
        "math: Kyoto Trip Budget\n// Variables, currencies, units, and totals\nflight: $920\nhotel_night: 18500 JPY\nstay = hotel_night * 4 in USD =\ntrain = 120 km in miles =\ntotal =",
        "# Welcome to RustNotes\nA calm, tactile scratchpad inspired by **AntiNote v2.0**.\n\n// Try typing `timer 25 5 : Focus` + Enter, or `::today` + Enter\nDocs: https://antinote.io/user-manual/getting-started",
    ];

    if let Some(first_blank) = existing.first() {
        let _ = store.update_note_content(&first_blank.id, samples[0]);
    } else {
        let _ = store.create_ephemeral(samples[0]);
    }
    for sample in &samples[1..] {
        let _ = store.create_ephemeral(sample);
    }
}

/// Minimal pure-Rust uncompressed RGBA PNG encoder (for clipboard image -> Tesseract OCR).
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
    let stride = width as usize * 4;
    for y in 0..height as usize {
        raw.push(0); // Filter type 0 (None)
        let start = y * stride;
        let end = (start + stride).min(rgba.len());
        if start < rgba.len() {
            raw.extend_from_slice(&rgba[start..end]);
        }
        if end - start < stride {
            raw.resize(raw.len() + (stride - (end - start)), 0);
        }
    }

    let zlib_data = zlib_store(&raw);
    let mut out = Vec::with_capacity(zlib_data.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // RGBA
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    write_png_chunk(&mut out, b"IHDR", &ihdr);
    write_png_chunk(&mut out, b"IDAT", &zlib_data);
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn zlib_store(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 16);
    out.push(0x78);
    out.push(0x01);
    let mut offset = 0;
    while offset < data.len() || offset == 0 {
        let end = (offset + 65535).min(data.len());
        let is_final = end >= data.len();
        let len = (end - offset) as u16;
        out.push(if is_final { 1 } else { 0 });
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(&data[offset..end]);
        offset = end;
        if is_final {
            break;
        }
    }
    let adler = adler32(data);
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &b in data {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_buf = Vec::with_capacity(4 + data.len());
    crc_buf.extend_from_slice(chunk_type);
    crc_buf.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::NewNoteAfter;

    fn test_app() -> RustNotesApp {
        let dir = std::env::temp_dir().join(format!("rustnotes-app-test-{}", uuid::Uuid::new_v4()));
        let store = NoteStore::open_in_memory().unwrap();
        RustNotesApp::from_store(
            store,
            AppLaunchConfig {
                data_dir: dir,
                demo: false,
                debug: false,
                exit_after_ms: None,
                ipc_rx: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn navigation_creates_past_newest_and_cleans_empty_ephemeral_notes() {
        let mut app = test_app();
        // Seed content in initial note
        let first_id = app.ephemeral[0].id.clone();
        app.ephemeral[0].content = "First note".into();
        app.store.update_note_content(&first_id, "First note").unwrap();

        // Stepping newer past index 0 creates a fresh blank note at index 0
        app.step_newer_or_create();
        assert_eq!(app.ephemeral.len(), 2);
        assert_eq!(app.ephemeral_idx, 0);
        assert!(app.ephemeral[0].is_empty());

        // Stepping older away from the empty note deletes it automatically
        app.step_older();
        assert_eq!(app.ephemeral.len(), 1);
        assert_eq!(app.ephemeral_idx, 0);
        assert_eq!(app.ephemeral[0].content, "First note");
    }

    #[test]
    fn focus_loss_creates_new_note_when_threshold_elapsed() {
        let mut app = test_app();
        let id = app.ephemeral[0].id.clone();
        app.ephemeral[0].content = "Existing note".into();
        app.store.update_note_content(&id, "Existing note").unwrap();
        app.settings.new_note_after = NewNoteAfter::Mins3;

        let now = Utc::now();
        app.focus_lost_at = Some(now - ChronoDuration::minutes(2));
        assert!(!app.check_focus_regained(now));
        assert_eq!(app.ephemeral.len(), 1);

        app.focus_lost_at = Some(now - ChronoDuration::minutes(5));
        assert!(app.check_focus_regained(now));
        assert_eq!(app.ephemeral.len(), 2);
        assert!(app.ephemeral[0].is_empty());
    }

    #[test]
    fn ipc_url_actions_update_live_app_state() {
        let mut app = test_app();
        let (outcome, reply) = app
            .apply_url_action(&UrlAction::CreateNote {
                content: "IPC Hello".into(),
            })
            .unwrap();
        assert!(matches!(outcome, UrlActionOutcome::NoteChanged(_)));
        assert!(reply.contains("\"status\":\"ok\""));
        assert_eq!(app.ephemeral[0].content, "IPC Hello");

        let (search_out, search_json) = app
            .apply_url_action(&UrlAction::Search {
                term: "IPC".into(),
                x_success: None,
            })
            .unwrap();
        assert!(matches!(search_out, UrlActionOutcome::SearchResults { .. }));
        assert!(search_json.contains("IPC Hello"));

        app.toggle_split_screen();
        assert!(app.settings.split_screen);
    }

    #[test]
    fn demo_seeding_populates_showcase_notes_on_fresh_store() {
        let store = NoteStore::open_in_memory().unwrap();
        seed_demo_notes_if_fresh(&store);
        let notes = store.list_ephemeral().unwrap();
        assert_eq!(notes.len(), 5);
        assert!(notes.iter().any(|n| n.content.starts_with("math:")));
        assert!(notes.iter().any(|n| n.content.starts_with("code: rs")));
    }

    #[test]
    fn rgba_png_encoder_produces_valid_signature_and_iend() {
        let png = encode_rgba_to_png(2, 2, &[255; 16]);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert!(png.windows(4).any(|w| w == b"IHDR"));
        assert!(png.windows(4).any(|w| w == b"IDAT"));
        assert!(png.windows(4).any(|w| w == b"IEND"));
    }

    struct HeadlessHarness {
        ctx: egui::Context,
        app: RustNotesApp,
        screen: egui::Rect,
        time: f64,
    }

    impl HeadlessHarness {
        fn new() -> Self {
            Self {
                ctx: egui::Context::default(),
                app: test_app(),
                screen: egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 640.0)),
                time: 0.0,
            }
        }

        fn step(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            self.time += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(self.screen),
                time: Some(self.time),
                predicted_dt: 0.05,
                events,
                ..Default::default()
            };
            self.ctx.run(raw, |ctx| self.app.update_ui(ctx))
        }

        fn hover(&mut self, pos: egui::Pos2) -> egui::FullOutput {
            self.step(vec![egui::Event::PointerMoved(pos)])
        }

        fn press(&mut self, pos: egui::Pos2, button: egui::PointerButton) -> egui::FullOutput {
            self.step(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ])
        }

        fn release(&mut self, pos: egui::Pos2, button: egui::PointerButton) -> egui::FullOutput {
            self.step(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ])
        }

        fn click(&mut self, pos: egui::Pos2) -> egui::FullOutput {
            self.press(pos, egui::PointerButton::Primary);
            self.release(pos, egui::PointerButton::Primary)
        }

        fn tap_single_frame(&mut self, pos: egui::Pos2) -> egui::FullOutput {
            self.step(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ])
        }

        fn press_key(&mut self, key: Key, modifiers: egui::Modifiers) -> egui::FullOutput {
            self.time += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(self.screen),
                time: Some(self.time),
                predicted_dt: 0.05,
                modifiers,
                events: vec![egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            };
            self.ctx.run(raw, |ctx| self.app.update_ui(ctx))
        }

        fn area_rect(&self, id: egui::Id) -> egui::Rect {
            self.ctx
                .memory(|m| m.area_rect(id))
                .expect("expected rendered area rect")
        }

        fn reveal_bottom_bar(&mut self) -> egui::Pos2 {
            let bottom_pos = egui::Pos2::new(self.screen.right() - 40.0, self.screen.bottom() - 24.0);
            for _ in 0..4 {
                self.hover(bottom_pos);
            }
            let bar_rect = self.area_rect(egui::Id::new("rustnotes_bottom_hover_bar"));
            egui::Pos2::new(bar_rect.right() - 20.0, bar_rect.center().y)
        }

        fn reveal_top_bar(&mut self) -> egui::Pos2 {
            let top_pos = egui::Pos2::new(self.screen.left() + 90.0, self.screen.top() + 18.0);
            for _ in 0..4 {
                self.hover(top_pos);
            }
            let bar_rect = self.area_rect(egui::Id::new("rustnotes_top_left_chrome"));
            egui::Pos2::new(bar_rect.left() + 14.0, bar_rect.center().y)
        }
    }

    fn find_text_center(output: &egui::FullOutput, needle: &str) -> Option<egui::Pos2> {
        fn walk_shape(shape: &egui::Shape, needle: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(text_shape) => {
                    if text_shape.galley.text().contains(needle) {
                        Some(text_shape.visual_bounding_rect().center())
                    } else {
                        None
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        if let Some(pos) = walk_shape(s, needle) {
                            return Some(pos);
                        }
                    }
                    None
                }
                _ => None,
            }
        }
        for clipped in &output.shapes {
            if let Some(pos) = walk_shape(&clipped.shape, needle) {
                return Some(pos);
            }
        }
        None
    }

    #[test]
    fn export_popup_toggles_dismisses_everywhere_and_switches_to_search_or_void() {
        let mut h = HeadlessHarness::new();
        let export_btn = h.reveal_bottom_bar();

        h.click(export_btn);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Export);

        let bottom_strip_outside = egui::Pos2::new(h.screen.center().x, h.screen.bottom() - 24.0);
        h.press(bottom_strip_outside, egui::PointerButton::Primary);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);

        let export_btn = h.reveal_bottom_bar();
        h.click(export_btn);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Export);
        h.tap_single_frame(egui::Pos2::new(120.0, 120.0));
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);

        let export_btn = h.reveal_bottom_bar();
        h.click(export_btn);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Export);
        h.press(egui::Pos2::new(120.0, 120.0), egui::PointerButton::Secondary);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);

        let export_btn = h.reveal_bottom_bar();
        h.click(export_btn);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Export);
        h.click(export_btn);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);

        let export_btn = h.reveal_bottom_bar();
        let out = h.click(export_btn);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Export);
        let search_row = find_text_center(&out, "Search All Notes").expect("search menu row");
        h.click(search_row);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Search);
        h.step(Vec::new());
        assert_eq!(h.app.active_overlay, ActiveOverlay::Search);
        h.press_key(Key::Escape, egui::Modifiers::NONE);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);

        let export_btn = h.reveal_bottom_bar();
        let out = h.click(export_btn);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Export);
        let void_row = find_text_center(&out, "Recover from The Void").expect("void menu row");
        h.click(void_row);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Void);
        h.step(Vec::new());
        assert_eq!(h.app.active_overlay, ActiveOverlay::Void);
    }

    #[test]
    fn settings_embedded_combobox_escape_closes_popup_before_window() {
        let mut h = HeadlessHarness::new();
        let settings_btn = h.reveal_top_bar();
        h.click(settings_btn);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Settings);
        h.press_key(Key::Escape, egui::Modifiers::NONE);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);

        h.press_key(Key::Comma, egui::Modifiers::COMMAND);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Settings);
        h.app.settings_ui.tab = crate::ui::settings_ui::SettingsTab::General;
        let out = h.step(Vec::new());

        let combo_pos = find_text_center(&out, "Never").expect("new_note_after combobox");
        h.click(combo_pos);
        assert!(h.ctx.memory(|m| m.any_popup_open()));
        assert_eq!(h.app.active_overlay, ActiveOverlay::Settings);

        h.press_key(Key::Escape, egui::Modifiers::NONE);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Settings);
        assert!(!h.ctx.memory(|m| m.any_popup_open()));

        h.press_key(Key::Escape, egui::Modifiers::NONE);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);
    }

    #[test]
    fn settings_non_embedded_viewport_dismisses_on_main_window_press_only() {
        use std::cell::RefCell;
        thread_local! {
            static CHILD_EVENTS: RefCell<Vec<egui::Event>> = const { RefCell::new(Vec::new()) };
        }

        let mut h = HeadlessHarness::new();
        h.ctx.set_embed_viewports(false);
        egui::Context::set_immediate_viewport_renderer(|ctx, mut viewport| {
            let events = CHILD_EVENTS.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
            let mut raw = egui::RawInput {
                viewport_id: viewport.ids.this,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(780.0, 560.0),
                )),
                events,
                ..Default::default()
            };
            raw.viewports
                .insert(viewport.ids.this, egui::ViewportInfo::default());
            let _ = ctx.run(raw, |child_ctx| (viewport.viewport_ui_cb)(child_ctx));
        });

        h.press_key(Key::Comma, egui::Modifiers::COMMAND);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Settings);

        CHILD_EVENTS.with(|cell| {
            *cell.borrow_mut() = vec![
                egui::Event::PointerMoved(egui::Pos2::new(200.0, 200.0)),
                egui::Event::PointerButton {
                    pos: egui::Pos2::new(200.0, 200.0),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
        });
        h.step(Vec::new());
        assert_eq!(h.app.active_overlay, ActiveOverlay::Settings);

        h.press(egui::Pos2::new(400.0, 320.0), egui::PointerButton::Primary);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);
    }

    #[test]
    fn void_modal_stays_open_inside_and_dismisses_on_outside_press_resetting_confirm() {
        let mut h = HeadlessHarness::new();
        let note = h.app.store.create_ephemeral("Gone note").unwrap();
        h.app.store.delete_to_void(&note.id).unwrap();
        h.app.reload_notes();

        h.app.open_overlay(ActiveOverlay::Void);
        h.step(Vec::new());
        assert_eq!(h.app.active_overlay, ActiveOverlay::Void);
        h.app.void_modal.confirm_empty = true;

        let panel_rect = h.area_rect(egui::Id::new("void_modal_panel"));
        h.click(egui::Pos2::new(panel_rect.left() + 40.0, panel_rect.top() + 20.0));
        assert_eq!(h.app.active_overlay, ActiveOverlay::Void);
        assert!(h.app.void_modal.confirm_empty);

        h.press(egui::Pos2::new(12.0, 12.0), egui::PointerButton::Primary);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);
        assert!(!h.app.void_modal.confirm_empty);

        h.app.open_overlay(ActiveOverlay::Void);
        h.step(Vec::new());
        h.app.void_modal.confirm_empty = true;
        h.press(egui::Pos2::new(12.0, 12.0), egui::PointerButton::Secondary);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);
        assert!(!h.app.void_modal.confirm_empty);
    }

    #[test]
    fn search_pane_dismisses_on_outside_press_and_suppresses_slot_bar() {
        let mut h = HeadlessHarness::new();
        h.app.viewing_slotted = true;
        h.app.settings.always_show_slot_bar = true;
        h.app.active_slot = SlotIndex::ALL[0];
        h.step(Vec::new());

        h.press_key(Key::F, egui::Modifiers::COMMAND);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Search);

        let slot_bar_pos = egui::Pos2::new(h.screen.center().x, h.screen.bottom() - 26.0);
        h.click(slot_bar_pos);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);
        assert_eq!(h.app.active_slot, SlotIndex::ALL[0]);

        h.press_key(Key::F, egui::Modifiers::COMMAND);
        assert_eq!(h.app.active_overlay, ActiveOverlay::Search);
        h.press(egui::Pos2::new(10.0, 10.0), egui::PointerButton::Secondary);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);
    }

    #[test]
    fn delete_confirmation_modal_cancels_on_outside_press_and_escape_without_deleting() {
        let mut h = HeadlessHarness::new();
        let id = h.app.ephemeral[0].id.clone();
        h.app.ephemeral[0].content = "Keep this note".into();
        h.app
            .store
            .update_note_content(&id, "Keep this note")
            .unwrap();
        h.app.settings.suppress_delete_warning = false;
        h.step(Vec::new());

        h.press_key(Key::D, egui::Modifiers::COMMAND);
        assert_eq!(
            h.app.active_overlay,
            ActiveOverlay::ConfirmDelete(id.clone())
        );
        h.step(Vec::new());

        let dialog_rect = h.area_rect(egui::Id::new("rustnotes_delete_dialog"));
        h.click(egui::Pos2::new(dialog_rect.center().x, dialog_rect.top() + 18.0));
        assert_eq!(
            h.app.active_overlay,
            ActiveOverlay::ConfirmDelete(id.clone())
        );

        h.press(egui::Pos2::new(16.0, 16.0), egui::PointerButton::Primary);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);
        assert_eq!(h.app.ephemeral[0].id, id);
        assert!(h.app.store.list_void().unwrap().is_empty());

        h.press_key(Key::D, egui::Modifiers::COMMAND);
        assert_eq!(
            h.app.active_overlay,
            ActiveOverlay::ConfirmDelete(id.clone())
        );
        h.press_key(Key::Escape, egui::Modifiers::NONE);
        assert_eq!(h.app.active_overlay, ActiveOverlay::None);
        assert_eq!(h.app.ephemeral[0].id, id);
        assert!(h.app.store.list_void().unwrap().is_empty());
    }
}
