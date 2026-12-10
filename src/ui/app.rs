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
    render_note_pane, CursorPlacement, NotePaneOutput, NotePaneState, PaneSummaryInfo,
};
use crate::ui::find_bar::{render_find_bar, FindBarAction, FindBarState};
use crate::ui::paper::paint_hairline;
use crate::ui::search_pane::{render_search_pane, SearchPaneAction, SearchPaneState};
use crate::ui::settings_ui::{render_settings_window, SettingsAction, SettingsUiState};
use crate::ui::slot_bar::{render_slot_bar, SlotBarState};
use crate::ui::theme::{hex_to_color32, hex_to_color32_alpha, ThemePalette, ThemeRegistry};
use crate::ui::timer_view::{
    fire_timer_alert, render_fullscreen_timer, render_timer_pill, TimerUiState,
};
use crate::ui::void_modal::{render_void_modal, VoidModalAction, VoidModalState};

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
    confirm_delete_id: Option<NoteId>,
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
            confirm_delete_id: None,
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
        if self.search_pane.open || self.settings_ui.open || self.void_modal.open {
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
            self.search_pane.open_pane(self.viewing_slotted);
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
                    self.confirm_delete_id = Some(id);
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
            self.settings_ui.open = !self.settings_ui.open;
            if self.settings_ui.open {
                self.settings_ui.backups =
                    list_backups(&self.data_dir.join("backups")).unwrap_or_default();
            }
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
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.settings.translucent_mode {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            let system_dark = false;
            let theme = self
                .themes
                .resolve_for_space(&self.settings, self.viewing_slotted, system_dark);
            let c = hex_to_color32(&theme.background);
            egui::Rgba::from(c).to_array()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now_secs = ctx.input(|i| i.time);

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

        let bar_fill = hex_to_color32_alpha(&active_theme.background_fade, bar_alpha);
        let hairline = hex_to_color32(&active_theme.type_hyper_light);
        let fg_main = hex_to_color32(&active_theme.type_main);
        let fg_subtle = hex_to_color32(&active_theme.type_subtle);
        let accent1 = hex_to_color32(&active_theme.accent1_main);

        // 10. Minimal Top Bar (~34px)
        egui::TopBottomPanel::top("rustnotes_top_bar")
            .exact_height(34.0)
            .frame(
                Frame::new()
                    .fill(bar_fill)
                    .inner_margin(Margin::symmetric(12, 4)),
            )
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                paint_hairline(
                    ui.painter(),
                    egui::Pos2::new(rect.left(), rect.bottom()),
                    egui::Pos2::new(rect.right(), rect.bottom()),
                    hairline,
                );

                ui.horizontal_centered(|ui| {
                    // Left: active space pill + keyword badge
                    let space_label = if self.settings.split_screen {
                        format!(
                            "Split · {} / {}",
                            self.ephemeral_idx + 1,
                            self.active_slot.planet_name()
                        )
                    } else if self.viewing_slotted {
                        format!("● {}", self.active_slot.planet_name())
                    } else {
                        format!(
                            "Ephemeral {}/{}",
                            self.ephemeral_idx + 1,
                            self.ephemeral.len()
                        )
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(space_label).size(11.5).strong().color(fg_main))
                                .fill(hex_to_color32_alpha(&active_theme.background, 190))
                                .stroke(Stroke::new(1.0_f32, hairline))
                                .corner_radius(CornerRadius::same(10)),
                        )
                        .on_hover_text("Click to swap Ephemeral / Slotted (Ctrl+T)")
                        .clicked()
                    {
                        self.swap_space();
                        self.slot_bar.touch(now_secs);
                    }

                    // Active keyword badge
                    let active_header =
                        parse_header(&self.current_focused_note().content, &self.settings);
                    if let Some(kind) = active_header.kind {
                        let kw_color = active_theme.accent_for_keyword(kind);
                        let kw_text = match kind {
                            KeywordKind::List => "list",
                            KeywordKind::Math => "math",
                            KeywordKind::Sum => "sum",
                            KeywordKind::Average => "avg",
                            KeywordKind::Count => "count",
                            KeywordKind::Code => active_header
                                .code_language
                                .as_deref()
                                .unwrap_or("code"),
                        };
                        Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(
                                kw_color.r(),
                                kw_color.g(),
                                kw_color.b(),
                                36,
                            ))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(7, 2))
                            .show(ui, |ui| {
                                ui.label(RichText::new(kw_text).size(11.0).strong().color(kw_color));
                            });
                    }

                    // Center: Timer pill
                    ui.add_space(6.0);
                    render_timer_pill(ui, &mut self.timer, &active_theme, &mut self.timer_ui);

                    // Right: Pin, Split, Search, Void, Export, Settings
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        if ui
                            .add(top_pill_button("⚙", false, &active_theme))
                            .on_hover_text("Settings (Ctrl+,)")
                            .clicked()
                        {
                            self.settings_ui.open = !self.settings_ui.open;
                            if self.settings_ui.open {
                                self.settings_ui.backups =
                                    list_backups(&self.data_dir.join("backups")).unwrap_or_default();
                            }
                        }

                        ui.menu_button(
                            RichText::new("Export").size(11.0).color(fg_subtle),
                            |ui| {
                                if ui.button("Export .txt").clicked() {
                                    self.export_current_note(ExportDestination::PlainText, now_secs);
                                    ui.close_menu();
                                }
                                if ui.button("Export .md").clicked() {
                                    self.export_current_note(ExportDestination::Markdown, now_secs);
                                    ui.close_menu();
                                }
                                if ui.button("Export .pdf").clicked() {
                                    self.export_current_note(ExportDestination::Pdf, now_secs);
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button("Send to Obsidian").clicked() {
                                    self.export_current_note(ExportDestination::Obsidian, now_secs);
                                    ui.close_menu();
                                }
                                if ui.button("Send to Bear").clicked() {
                                    self.export_current_note(ExportDestination::Bear, now_secs);
                                    ui.close_menu();
                                }
                                if ui.button("Custom URL Scheme").clicked() {
                                    self.export_current_note(ExportDestination::CustomUrl, now_secs);
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button("OCR Clipboard Image").clicked() {
                                    self.run_ocr_from_clipboard(now_secs);
                                    ui.close_menu();
                                }
                                if ui.button("Export All (.zip)").clicked() {
                                    self.export_all_zip(now_secs);
                                    ui.close_menu();
                                }
                            },
                        );

                        if ui
                            .add(top_pill_button("Void", self.void_modal.open, &active_theme))
                            .on_hover_text("Open The Void (deleted notes)")
                            .clicked()
                        {
                            self.void_notes_cache = self.store.list_void().unwrap_or_default();
                            self.void_modal.open = !self.void_modal.open;
                        }

                        if ui
                            .add(top_pill_button("Search", self.search_pane.open, &active_theme))
                            .on_hover_text("Search notes (Ctrl+F)")
                            .clicked()
                        {
                            self.search_pane.open_pane(self.viewing_slotted);
                        }

                        if ui
                            .add(top_pill_button("Split", self.settings.split_screen, &active_theme))
                            .on_hover_text("Toggle Split Screen (Ctrl+Shift+T)")
                            .clicked()
                        {
                            self.toggle_split_screen();
                            self.slot_bar.touch(now_secs);
                        }

                        let pin_text = if self.settings.pinned { "Pinned" } else { "Pin" };
                        if ui
                            .add(top_pill_button(pin_text, self.settings.pinned, &active_theme))
                            .on_hover_text("Pin window on top (Ctrl+P)")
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
                        }
                    });
                });
            });

        // 11. Minimal Bottom Bar (~28px)
        egui::TopBottomPanel::bottom("rustnotes_bottom_bar")
            .exact_height(28.0)
            .frame(
                Frame::new()
                    .fill(bar_fill)
                    .inner_margin(Margin::symmetric(14, 3)),
            )
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                paint_hairline(
                    ui.painter(),
                    egui::Pos2::new(rect.left(), rect.top()),
                    egui::Pos2::new(rect.right(), rect.top()),
                    hairline,
                );

                ui.horizontal_centered(|ui| {
                    if self.settings.show_note_count {
                        let count_str = if self.viewing_slotted && !self.settings.split_screen {
                            format!("Slot {} / 9", self.active_slot.shortcut_number())
                        } else {
                            format!("{} / {}", self.ephemeral_idx + 1, self.ephemeral.len())
                        };
                        ui.label(RichText::new(count_str).size(11.0).color(fg_subtle));
                    }

                    // Active summary pill (sum / avg / count)
                    let active_summary = if self.settings.split_screen && self.active_pane_is_secondary {
                        self.secondary_pane.summary_info.clone()
                    } else {
                        self.primary_pane.summary_info.clone()
                    };
                    match active_summary {
                        PaneSummaryInfo::Sum(total) => {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(format!("Total: {total}"))
                                            .size(11.0)
                                            .strong()
                                            .color(hex_to_color32(&active_theme.accent3_main)),
                                    )
                                    .fill(hex_to_color32_alpha(&active_theme.background, 200))
                                    .corner_radius(CornerRadius::same(8)),
                                )
                                .on_hover_text("Click to copy total")
                                .clicked()
                            {
                                copy_to_clipboard(&total);
                                self.show_toast(format!("Copied {total}"), now_secs);
                            }
                        }
                        PaneSummaryInfo::Avg { formatted, count } => {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(format!("Avg: {formatted} ({count})"))
                                            .size(11.0)
                                            .strong()
                                            .color(hex_to_color32(&active_theme.accent4_main)),
                                    )
                                    .fill(hex_to_color32_alpha(&active_theme.background, 200))
                                    .corner_radius(CornerRadius::same(8)),
                                )
                                .on_hover_text("Click to copy average")
                                .clicked()
                            {
                                copy_to_clipboard(&formatted);
                                self.show_toast(format!("Copied {formatted}"), now_secs);
                            }
                        }
                        PaneSummaryInfo::Count(c) => {
                            let summary = format!(
                                "{} items · {} lines · {} words · {} chars · Ease {:.0} · Grade {:.1}",
                                c.items, c.lines, c.words, c.characters, c.reading_ease, c.grade_level
                            );
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(&summary)
                                            .size(10.5)
                                            .color(hex_to_color32(&active_theme.accent5_main)),
                                    )
                                    .fill(hex_to_color32_alpha(&active_theme.background, 200))
                                    .corner_radius(CornerRadius::same(8)),
                                )
                                .on_hover_text("Click to copy counts")
                                .clicked()
                            {
                                copy_to_clipboard(&summary);
                                self.show_toast("Copied counts", now_secs);
                            }
                        }
                        PaneSummaryInfo::None => {}
                    }

                    // Blinking AutoPaste badge
                    if self.autopaste.active {
                        let blink = ((now_secs * 2.5) as i64) % 2 == 0;
                        let badge_bg = if blink {
                            accent1
                        } else {
                            hex_to_color32(&active_theme.accent1_secondary)
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("● AutoPaste")
                                        .size(10.5)
                                        .strong()
                                        .color(hex_to_color32(&active_theme.type_reverse)),
                                )
                                .fill(badge_bg)
                                .corner_radius(CornerRadius::same(8)),
                            )
                            .on_hover_text("Click to stop AutoPaste")
                            .clicked()
                        {
                            self.autopaste.stop();
                            self.show_toast("AutoPaste stopped", now_secs);
                        }
                    }

                    // Right side: Toast + Quick Export
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("↗").size(12.0).color(fg_subtle))
                                    .frame(false),
                            )
                            .on_hover_text("Quick Export (Ctrl+S)")
                            .clicked()
                        {
                            let dest = self
                                .settings
                                .quick_export_destination
                                .unwrap_or(ExportDestination::PlainText);
                            self.export_current_note(dest, now_secs);
                        }

                        if let Some((msg, _)) = &self.toast {
                            ui.label(
                                RichText::new(msg)
                                    .size(11.0)
                                    .color(hex_to_color32(&active_theme.accent2_main)),
                            );
                        }
                    });
                });
            });

        // 12. Central Note Canvas (Single or Split Screen)
        let mut slot_anchor_rect: Option<egui::Rect> = None;

        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                // Find & Replace inline bar at top of active note
                if self.find_bar.open {
                    let cur_content = self.current_focused_note().content.clone();
                    let find_action =
                        render_find_bar(ui, &cur_content, &active_theme, &mut self.find_bar);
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

        // 13. Floating Planet Slot Bar when viewing slotted notes or in split screen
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

        // 14. Search & Note Switcher Overlay (`Ctrl+F`)
        match render_search_pane(
            ctx,
            &self.ephemeral,
            &self.slotted,
            &self.settings,
            &active_theme,
            &mut self.search_pane,
        ) {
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

        // 15. The Void Modal
        match render_void_modal(ctx, &self.void_notes_cache, &active_theme, &mut self.void_modal) {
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

        // 16. Settings Window
        let settings_actions = render_settings_window(
            ctx,
            &mut self.settings,
            &self.themes,
            &self.extensions,
            &self.data_dir,
            &active_theme,
            &mut self.settings_ui,
        );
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
                            self.show_toast(format!("Refreshed {count} currency rates"), now_secs);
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
                            self.show_toast(format!("Saved theme to {}", path.display()), now_secs);
                        }
                        Err(err) => self.show_toast(format!("Theme save failed: {err}"), now_secs),
                    }
                }
                SettingsAction::ReloadCustomThemes => {
                    let warnings = self.themes.reload_custom_themes();
                    self.applied_theme_key = None;
                    if warnings.is_empty() {
                        self.show_toast("Reloaded custom themes", now_secs);
                    } else {
                        self.show_toast(format!("Reloaded with {} warning(s)", warnings.len()), now_secs);
                    }
                }
                SettingsAction::BulkDeleteOlderThanDays(days) => {
                    let cutoff = Utc::now() - ChronoDuration::days(days as i64);
                    if let Ok(n) = self.store.expire_unmodified_before(cutoff) {
                        self.reload_notes();
                        self.show_toast(format!("Moved {n} old note(s) to The Void"), now_secs);
                    }
                }
                SettingsAction::OpenVoid => {
                    self.void_notes_cache = self.store.list_void().unwrap_or_default();
                    self.void_modal.open = true;
                }
                SettingsAction::EmptyVoid => {
                    if let Ok(n) = self.store.empty_void() {
                        self.void_notes_cache.clear();
                        self.show_toast(format!("Emptied {n} note(s) from The Void"), now_secs);
                    }
                }
                SettingsAction::BackupNow => {
                    if let Some(db_path) = self.store.db_path().map(Path::to_path_buf) {
                        let backup_dir = self.data_dir.join("backups");
                        match create_backup(&db_path, &backup_dir, self.settings.clamped_backups_to_keep()) {
                            Ok(path) => {
                                self.last_backup_at = Some(Utc::now());
                                self.settings_ui.backups = list_backups(&backup_dir).unwrap_or_default();
                                self.show_toast(format!("Backup created: {}", path.file_name().and_then(|n| n.to_str()).unwrap_or("backup")), now_secs);
                            }
                            Err(err) => self.show_toast(format!("Backup failed: {err}"), now_secs),
                        }
                    }
                }
                SettingsAction::RestoreBackup(backup_path) => {
                    if let Some(db_path) = self.store.db_path().map(Path::to_path_buf) {
                        let backup_dir = self.data_dir.join("backups");
                        match restore_backup(&backup_path, &db_path, &backup_dir, self.settings.clamped_backups_to_keep()) {
                            Ok(_) => {
                                if let Ok(new_store) = NoteStore::open(&db_path) {
                                    self.store = new_store;
                                    self.reload_notes();
                                    self.settings_ui.backups = list_backups(&backup_dir).unwrap_or_default();
                                    self.show_toast("Restored database from backup", now_secs);
                                }
                            }
                            Err(err) => self.show_toast(format!("Restore failed: {err}"), now_secs),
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

        // 17. Delete confirmation modal (when `suppress_delete_warning` is false)
        if let Some(pending_id) = self.confirm_delete_id.clone() {
            egui::Window::new("Move to The Void?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label("Move this ephemeral note to The Void? You can recover it later.");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Move to Void")
                                        .color(hex_to_color32(&active_theme.type_reverse)),
                                )
                                .fill(accent1),
                            )
                            .clicked()
                        {
                            self.delete_ephemeral_note(&pending_id);
                            self.confirm_delete_id = None;
                            self.show_toast("Moved note to The Void", now_secs);
                        }
                        if ui.button("Cancel").clicked() {
                            self.confirm_delete_id = None;
                        }
                    });
                });
        }
    }
}

fn top_pill_button<'a>(label: &'a str, active: bool, theme: &ThemePalette) -> egui::Button<'a> {
    let text_color = if active {
        hex_to_color32(&theme.type_reverse)
    } else {
        hex_to_color32(&theme.type_subtle)
    };
    let fill = if active {
        hex_to_color32(&theme.accent1_main)
    } else {
        Color32::TRANSPARENT
    };
    egui::Button::new(RichText::new(label).size(11.0).color(text_color))
        .fill(fill)
        .corner_radius(CornerRadius::same(7))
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
    let accent = hex_to_color32(&theme.accent1_main);
    let sel_bg = hex_to_color32_alpha(&theme.accent2_main, 78);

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
    visuals.selection.stroke = Stroke::new(1.0_f32, accent);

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
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);

    visuals.widgets.active.bg_fill = accent;
    visuals.widgets.active.weak_bg_fill = accent;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, hex_to_color32(&theme.type_reverse));
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, accent);
    visuals.widgets.active.corner_radius = CornerRadius::same(7);

    visuals.hyperlink_color = hex_to_color32(&theme.accent1_secondary);
    visuals.warn_fg_color = hex_to_color32(&theme.accent5_main);
    visuals.error_fg_color = accent;
    visuals.text_cursor.stroke = Stroke::new(1.6_f32, accent);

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
}
