use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use rune::tok::motion;
use rune::{
    canvas_with, col, el, row, text, AppHandle, Color, Cursor, Cx, El, FileDialogOptions, Image,
    ImageCache, Key, KeyEvent, LineCap, MenuItem, Mods, ScrollSpec, Shape, Shortcut, SurfaceFit,
    Tx, Waker, WheelHandler, WindowHandle,
};

use crate::domain::{
    ColorMode, ExportDestination, KeywordKind, Note, NoteId, NoteSpace, Settings, SlotIndex,
    TextSize, VoidNote,
};
use crate::engine::autopaste::AutoPasteState;
use crate::engine::find::{replace_all, replace_one};
use crate::engine::keyword::parse_header;
use crate::engine::timer::{TimerCommand, TimerState, TimerStatus};
use crate::extensions::{CommandType, ExtensionRegistry};
use crate::integrations::{
    build_bear_url, build_custom_url, build_obsidian_url, check_for_update_at, commit_sync_batch,
    execute_sync_batch, execute_url_action, export_all_to_zip_full, export_to_markdown,
    export_to_pdf, export_to_txt, fetch_daily_rates, install_update, ocr_image_bytes,
    ocr_image_file, prepare_sync_batch, resolved_releases_api_url, spawn_relaunch_helper,
    test_connection, InstallTarget, SyncConfig, SyncEvent, SyncState, UpdateCheckOutcome,
    UpdateEvent, UpdateState, UrlAction, UrlActionOutcome, RELEASES_PAGE_URL,
};
use crate::storage::{
    create_backup, extract_managed_image_filenames, format_image_markdown, import_image_file,
    insert_image_markdown, is_supported_image_extension, is_supported_image_file, list_backups,
    remove_image_markdown, restore_backup, save_image_bytes, should_auto_backup,
    validate_sqlite_backup, NoteStore,
    IMAGES_DIR_NAME, MAX_IMAGE_BYTES, SUPPORTED_IMAGE_EXTENSIONS,
};
use crate::ui::editor::{
    apply_extension_result, apply_list_check_trigger, apply_slash_keyword_result,
    line_bounds_at_byte, start_timer_from_cmd, sync_editor_blocks,
    sync_editor_blocks_from_parsed, view_note_pane, CursorPlacement, NotePaneState,
    PRIMARY_EDITOR_KEY, SECONDARY_EDITOR_KEY,
};
use crate::ui::find_bar::{view_find_bar, FindBarState, FIND_INPUT_KEY};
use crate::ui::fonts::{
    font_display_name, note_font_stack, ui_text_style, FontFilter, FontRegistry,
    DEFAULT_FONT_FAMILY, SUPPORTED_FONT_EXTENSIONS,
};
use crate::ui::scrollbar::{scrollbar_colors_for_theme, with_vertical_scrollbar};
use crate::ui::search_pane::{
    handle_search_pane_key, view_search_pane, SearchPaneState, SEARCH_INPUT_KEY,
};
use crate::ui::settings_ui::{view_settings_modal, SettingsTab, SettingsUiState};
use crate::ui::slot_bar::{view_slot_bar, SlotBarState};
use crate::ui::theme::{contrast_ink, hex_to_color, hex_to_color_alpha, ThemePalette, ThemeRegistry};
use crate::ui::format_shortcut;
use crate::ui::timer_view::{
    fire_timer_alert, view_fullscreen_timer, view_timer_pill, TimerUiState,
};
use crate::ui::void_modal::{view_void_modal, VoidModalState};

const INLINE_IMAGE_CACHE_CAPACITY: usize = 64;
const FULL_IMAGE_CACHE_CAPACITY: usize = 8;

fn scale_key(scale: f32) -> u32 {
    let s = if scale.is_finite() { scale } else { 1.0 };
    (s.max(1.0) * 100.0).round() as u32
}

struct LruImageMap {
    entries: HashMap<(PathBuf, u32), (Image, u64)>,
    tick: u64,
    capacity: usize,
}

impl LruImageMap {
    fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            tick: 0,
            capacity: capacity.max(1),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn get(&mut self, key: &(PathBuf, u32)) -> Option<Image> {
        if self.entries.contains_key(key) {
            let tick = self.next_tick();
            if let Some((img, entry_tick)) = self.entries.get_mut(key) {
                *entry_tick = tick;
                return Some(img.clone());
            }
        }
        None
    }

    fn insert(&mut self, key: (PathBuf, u32), img: Image) {
        let tick = self.next_tick();
        if let Some(slot) = self.entries.get_mut(&key) {
            *slot = (img, tick);
            return;
        }
        while self.entries.len() >= self.capacity {
            if let Some(lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, t))| *t)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&lru_key);
            } else {
                break;
            }
        }
        self.entries.insert(key, (img, tick));
    }

    fn remove_path(&mut self, path: &Path) -> Vec<Image> {
        let mut removed = Vec::new();
        self.entries.retain(|(p, _), (img, _)| {
            if p == path {
                removed.push(img.clone());
                false
            } else {
                true
            }
        });
        removed
    }
}

pub struct AppImageCache {
    cache: ImageCache,
    handles: Mutex<LruImageMap>,
    full_handles: Mutex<LruImageMap>,
    pending: Mutex<Vec<Image>>,
    dims_cache: Mutex<HashMap<PathBuf, Option<(u32, u32)>>>,
}

impl AppImageCache {
    pub fn new(waker: Waker) -> Self {
        Self {
            cache: ImageCache::new(waker),
            handles: Mutex::new(LruImageMap::new(INLINE_IMAGE_CACHE_CAPACITY)),
            full_handles: Mutex::new(LruImageMap::new(FULL_IMAGE_CACHE_CAPACITY)),
            pending: Mutex::new(Vec::new()),
            dims_cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn probe_dimensions(&self, path: &Path) -> Option<(u32, u32)> {
        {
            let map = self.dims_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(&cached) = map.get(path) {
                return cached;
            }
        }
        let probed = crate::storage::probe_image_dimensions(path);
        let mut map = self.dims_cache.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= 256 {
            map.clear();
        }
        map.insert(path.to_path_buf(), probed);
        probed
    }

    fn track_if_pending(&self, img: &Image) {
        if !img.is_ready() && img.error().is_none() {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let id = img.id();
            if !pending.iter().any(|p| p.id() == id) {
                pending.push(img.clone());
            }
        }
    }

    /// Returns `(any_newly_ready, any_still_pending)` so `poll()` can force a view rebuild
    /// as soon as background image decodes finish.
    pub fn poll_pending(&self) -> (bool, bool) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.is_empty() {
            return (false, false);
        }
        let before = pending.len();
        pending.retain(|img| !img.is_ready() && img.error().is_none());
        let newly_ready = pending.len() < before;
        let still_pending = !pending.is_empty();
        (newly_ready, still_pending)
    }

    pub fn get_or_load(&self, path: &Path, scale: f32) -> Image {
        let s_key = scale_key(scale);
        let effective_scale = (s_key as f32) / 100.0;
        let key = (path.to_path_buf(), s_key);
        let img = {
            let mut map = self.handles.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&key) {
                existing
            } else {
                let img = self.cache.file_scaled(path, 800.0, effective_scale);
                map.insert(key, img.clone());
                img
            }
        };
        self.track_if_pending(&img);
        img
    }

    pub fn load_full(&self, path: &Path, scale: f32) -> Image {
        let s_key = scale_key(scale);
        let effective_scale = (s_key as f32) / 100.0;
        let key = (path.to_path_buf(), s_key);
        let img = {
            let mut map = self.full_handles.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&key) {
                existing
            } else {
                let img = self.cache.file(path, 1600.0, effective_scale);
                map.insert(key, img.clone());
                img
            }
        };
        self.track_if_pending(&img);
        img
    }

    pub fn invalidate(&self, path: &Path) {
        let mut removed_ids = Vec::new();
        {
            let mut map = self.handles.lock().unwrap_or_else(|e| e.into_inner());
            for img in map.remove_path(path) {
                removed_ids.push(img.id());
            }
        }
        {
            let mut map = self.full_handles.lock().unwrap_or_else(|e| e.into_inner());
            for img in map.remove_path(path) {
                removed_ids.push(img.id());
            }
        }
        if !removed_ids.is_empty() {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            pending.retain(|p| !removed_ids.contains(&p.id()));
        }
        let mut dims = self.dims_cache.lock().unwrap_or_else(|e| e.into_inner());
        dims.remove(path);
    }

    #[cfg(test)]
    fn inline_len(&self) -> usize {
        self.handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .len()
    }

    #[cfg(test)]
    fn inline_contains(&self, path: &Path, scale: f32) -> bool {
        let key = (path.to_path_buf(), scale_key(scale));
        self.handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .contains_key(&key)
    }

    #[cfg(test)]
    fn full_len(&self) -> usize {
        self.full_handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .len()
    }

    #[cfg(test)]
    fn full_contains(&self, path: &Path, scale: f32) -> bool {
        let key = (path.to_path_buf(), scale_key(scale));
        self.full_handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .contains_key(&key)
    }
}

fn collect_removed_managed_images(
    old_content: &str,
    new_content: &str,
    out: &mut HashSet<String>,
) {
    if old_content == new_content || !old_content.contains("![") {
        return;
    }
    let old_imgs = extract_managed_image_filenames(old_content);
    if old_imgs.is_empty() {
        return;
    }
    let new_imgs: HashSet<String> = extract_managed_image_filenames(new_content)
        .into_iter()
        .collect();
    for fname in old_imgs {
        if !new_imgs.contains(&fname) {
            out.insert(fname);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LightboxZoom {
    Fit,
    Scale(f32),
}

const LIGHTBOX_ZOOM_STEPS: &[f32] = &[0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0];

#[derive(Clone, Debug)]
pub struct LightboxImage {
    pub path: PathBuf,
    pub alt: String,
    pub is_secondary: bool,
    pub markdown_range: Range<usize>,
}

pub struct IpcRequest {
    pub action: UrlAction,
    pub reply: Option<Sender<String>>,
    pub claimed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

enum BackgroundWorkResult {
    Ocr {
        target_note_id: NoteId,
        is_secondary: bool,
        insert_after_byte: Option<usize>,
        source_label: &'static str,
        result: Result<String, String>,
    },
    ImagesImported {
        target_note_id: NoteId,
        is_secondary: bool,
        cursor_byte: usize,
        selection: Option<(usize, usize)>,
        imported: Vec<(String, String)>,
        errors: Vec<String>,
    },
}

#[derive(Clone)]
struct UiWakeHandle {
    waker: Option<Waker>,
    app_handle: Option<AppHandle<RustNotesApp>>,
}

impl UiWakeHandle {
    fn wake(&self) {
        if let Some(w) = &self.waker {
            w();
        }
        if let Some(h) = &self.app_handle {
            h.update(|_, tx| tx.request_poll());
        }
    }
}

pub struct AppLaunchConfig {
    pub data_dir: PathBuf,
    pub custom_data_dir: Option<PathBuf>,
    pub demo: bool,
    pub debug: bool,
    pub auto_update_check: bool,
    pub exit_after_ms: Option<u64>,
    pub ipc_rx: Option<Receiver<IpcRequest>>,
}

const DIRTY_NOTE_DEBOUNCE: Duration = Duration::from_millis(250);

pub struct RustNotesApp {
    pub store: NoteStore,
    pub data_dir: PathBuf,
    pub settings: Settings,
    pub themes: ThemeRegistry,
    pub fonts: FontRegistry,
    pub extensions: ExtensionRegistry,
    applied_font_stack: Option<String>,

    pub ephemeral: Vec<Note>,
    pub ephemeral_idx: usize,
    pub slotted: Vec<Note>,
    pub active_slot: SlotIndex,
    pub viewing_slotted: bool,
    pub dirty_notes: HashMap<NoteId, Instant>,
    dirty_wake_at: Option<f64>,

    pub primary_pane: NotePaneState,
    pub secondary_pane: NotePaneState,
    pub active_pane_is_secondary: bool,

    pub search_pane: SearchPaneState,
    pub find_bar: FindBarState,
    pub timer: TimerState,
    pub timer_ui: TimerUiState,
    pub autopaste: AutoPasteState,
    last_autopaste_poll_secs: f64,

    pub void_modal: VoidModalState,
    pub void_notes_cache: Vec<VoidNote>,
    pub settings_ui: SettingsUiState,
    pub slot_bar: SlotBarState,

    pub currency_rates: BTreeMap<String, f64>,
    pub currency_updated_at: Option<DateTime<Utc>>,

    pub toast: Option<(String, f64)>,
    pub confirm_delete_id: Option<NoteId>,
    pub images: AppImageCache,
    image_waker: Option<Waker>,
    pub lightbox_image: Option<LightboxImage>,
    pub lightbox_zoom: LightboxZoom,
    bg_tx: Sender<BackgroundWorkResult>,
    bg_rx: Receiver<BackgroundWorkResult>,
    pending_bg_jobs: usize,
    pending_image_imports: usize,
    protected_undo_images: HashSet<String>,
    pub top_chrome_hovered: bool,
    pub bottom_chrome_hovered: bool,
    pub chrome_hidden_while_editing: bool,
    chrome_hover_suppressed: bool,
    chrome_suppress_origin: Option<[f32; 2]>,
    cached_titlebar_leading: Cell<f32>,
    prev_titlebar_controls_visible: Cell<bool>,
    pub export_menu_open: bool,
    pub image_nav_open: bool,
    pub compact_inline_images: bool,
    pub cmd_held: bool,
    pub window_visible: bool,
    pub focus_lost_at: Option<DateTime<Utc>>,
    pub window_handle: Option<WindowHandle>,
    pub app_handle: Option<AppHandle<RustNotesApp>>,

    pub update_state: UpdateState,
    pub update_api_url: Option<String>,
    update_tx: Sender<UpdateEvent>,
    update_rx: Receiver<UpdateEvent>,
    custom_data_dir: Option<PathBuf>,
    auto_update_check: bool,
    auto_update_triggered: bool,

    pub sync_state: SyncState,
    sync_tx: Sender<SyncEvent>,
    sync_rx: Receiver<SyncEvent>,
    sync_in_flight: bool,
    sync_followup_needed: bool,
    sync_followup_at_secs: Option<f64>,
    sync_followup_attempts: u8,
    auto_sync_startup_done: bool,
    last_sync_poll_secs: f64,
    last_local_mutation_secs: Option<f64>,

    swipe_accum_x: f32,
    last_swipe_secs: f64,
    last_backup_check_secs: f64,
    last_backup_at: Option<DateTime<Utc>>,
    last_clock_secs: f64,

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

        let fonts_dir = config.data_dir.join("fonts");
        let fonts = FontRegistry::new(fonts_dir);

        let ext_dir = settings
            .custom_extensions_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| config.data_dir.join("extensions"));
        let extensions = ExtensionRegistry::new(Some(ext_dir));

        let initial_theme = themes.resolve(&settings.light_theme).clone();
        let mut settings_ui = SettingsUiState::new(initial_theme, &settings);
        settings_ui.backups = list_backups(&config.data_dir.join("backups")).unwrap_or_default();
        settings_ui.sync_device_id = store.device_id().unwrap_or_default();
        settings_ui.sync_pending_count =
            if settings.privacy_allow_sync && !settings.sync_server_url.trim().is_empty() {
                store.pending_sync_count().unwrap_or(0)
            } else {
                0
            };
        settings_ui.sync_last_at = store.last_sync_at().ok().flatten();
        let last_backup_at = settings_ui.backups.first().map(|b| b.modified);

        let viewing_slotted = settings.use_slotted_as_main;
        let mut primary_pane = NotePaneState::new("primary");
        primary_pane.request_focus = true;
        let (update_tx, update_rx) = std::sync::mpsc::channel();
        let (sync_tx, sync_rx) = std::sync::mpsc::channel();
        let (bg_tx, bg_rx) = std::sync::mpsc::channel();

        let mut app = Self {
            store,
            data_dir: config.data_dir,
            settings,
            themes,
            fonts,
            extensions,
            applied_font_stack: None,
            ephemeral,
            ephemeral_idx: 0,
            slotted,
            active_slot: SlotIndex::ALL[0],
            viewing_slotted,
            dirty_notes: HashMap::new(),
            dirty_wake_at: None,
            primary_pane,
            secondary_pane: NotePaneState::new("secondary"),
            active_pane_is_secondary: false,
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
            images: AppImageCache::new(Arc::new(|| {})),
            image_waker: None,
            lightbox_image: None,
            lightbox_zoom: LightboxZoom::Fit,
            bg_tx,
            bg_rx,
            pending_bg_jobs: 0,
            pending_image_imports: 0,
            protected_undo_images: HashSet::new(),
            top_chrome_hovered: false,
            bottom_chrome_hovered: false,
            chrome_hidden_while_editing: false,
            chrome_hover_suppressed: false,
            chrome_suppress_origin: None,
            cached_titlebar_leading: Cell::new(0.0),
            prev_titlebar_controls_visible: Cell::new(true),
            export_menu_open: false,
            image_nav_open: false,
            compact_inline_images: false,
            cmd_held: false,
            window_visible: true,
            focus_lost_at: None,
            window_handle: None,
            app_handle: None,
            update_state: UpdateState::Idle,
            update_api_url: None,
            update_tx,
            update_rx,
            custom_data_dir: config.custom_data_dir,
            auto_update_check: config.auto_update_check,
            auto_update_triggered: false,
            sync_state: SyncState::Idle,
            sync_tx,
            sync_rx,
            sync_in_flight: false,
            sync_followup_needed: false,
            sync_followup_at_secs: None,
            sync_followup_attempts: 0,
            auto_sync_startup_done: false,
            last_sync_poll_secs: 0.0,
            last_local_mutation_secs: None,
            swipe_accum_x: 0.0,
            last_swipe_secs: -10.0,
            last_backup_check_secs: 0.0,
            last_backup_at,
            last_clock_secs: 0.0,
            ipc_rx: config.ipc_rx,
            exit_after_ms: config.exit_after_ms,
            started_at: Instant::now(),
            debug_log: config.debug,
        };
        app.sync_panes_to_notes();
        app.cleanup_orphan_images();
        Ok(app)
    }

    pub fn sync_panes_to_notes(&mut self) {
        if self.settings.split_screen {
            let eph_id = self.current_ephemeral().id.clone();
            let eph_content = self.current_ephemeral().content.clone();
            let slot_id = self.current_slotted().id.clone();
            let slot_content = self.current_slotted().content.clone();
            self.primary_pane.bind_note(
                &eph_id,
                &eph_content,
                &self.settings,
                &self.currency_rates,
            );
            self.secondary_pane.bind_note(
                &slot_id,
                &slot_content,
                &self.settings,
                &self.currency_rates,
            );
        } else {
            let (id, content) = if self.viewing_slotted {
                let n = self.current_slotted();
                (n.id.clone(), n.content.clone())
            } else {
                let n = self.current_ephemeral();
                (n.id.clone(), n.content.clone())
            };
            self.primary_pane
                .bind_note(&id, &content, &self.settings, &self.currency_rates);
        }
    }

    pub fn save_settings(&mut self) {
        if let Err(err) = self.store.save_settings(&self.settings) {
            if self.debug_log {
                eprintln!("[rustnotes] save_settings error: {err}");
            }
        }
        self.sync_panes_to_notes();
        if let Some(id) = self.primary_pane.note_id.clone() {
            self.primary_pane
                .ensure_parse_cache(&id, &self.settings, &self.currency_rates);
        }
        if let Some(id) = self.secondary_pane.note_id.clone() {
            self.secondary_pane
                .ensure_parse_cache(&id, &self.settings, &self.currency_rates);
        }
    }

    pub fn reload_notes(&mut self) {
        self.flush_dirty_notes();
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
        if let Ok(sl) = self.store.list_slotted() {
            self.slotted = sl;
        }
        if let Ok(v) = self.store.list_void() {
            self.void_notes_cache = v;
        }
        self.sync_panes_to_notes();
    }

    pub fn current_ephemeral(&self) -> &Note {
        &self.ephemeral[self.ephemeral_idx.min(self.ephemeral.len() - 1)]
    }

    pub fn current_slotted(&self) -> &Note {
        let idx = self.active_slot.get() as usize;
        &self.slotted[idx.min(self.slotted.len().saturating_sub(1))]
    }

    pub fn pane_note_id(&self, is_secondary: bool) -> NoteId {
        if self.settings.split_screen {
            if is_secondary {
                self.current_slotted().id.clone()
            } else {
                self.current_ephemeral().id.clone()
            }
        } else if self.viewing_slotted {
            self.current_slotted().id.clone()
        } else {
            self.current_ephemeral().id.clone()
        }
    }

    pub fn pane_note_content(&self, is_secondary: bool) -> &str {
        if self.settings.split_screen {
            if is_secondary {
                &self.current_slotted().content
            } else {
                &self.current_ephemeral().content
            }
        } else if self.viewing_slotted {
            &self.current_slotted().content
        } else {
            &self.current_ephemeral().content
        }
    }

    pub fn current_focused_note(&self) -> &Note {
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

    pub fn current_focused_note_mut(&mut self) -> &mut Note {
        if self.settings.split_screen {
            if self.active_pane_is_secondary {
                let idx = self.active_slot.get() as usize;
                &mut self.slotted[idx]
            } else {
                let idx = self.ephemeral_idx.min(self.ephemeral.len() - 1);
                &mut self.ephemeral[idx]
            }
        } else if self.viewing_slotted {
            let idx = self.active_slot.get() as usize;
            &mut self.slotted[idx]
        } else {
            let idx = self.ephemeral_idx.min(self.ephemeral.len() - 1);
            &mut self.ephemeral[idx]
        }
    }

    fn update_in_memory_note(&mut self, id: &NoteId, content: &str) {
        if let Some(n) = self.ephemeral.iter_mut().find(|n| &n.id == id) {
            n.content.clear();
            n.content.push_str(content);
            n.updated_at = Utc::now();
        } else if let Some(n) = self.slotted.iter_mut().find(|n| &n.id == id) {
            n.content.clear();
            n.content.push_str(content);
            n.updated_at = Utc::now();
        }
    }

    pub fn persist_note_by_id(&mut self, id: &NoteId, content: &str) {
        self.update_in_memory_note(id, content);
        self.dirty_notes.remove(id);
        if let Err(err) = self.store.update_note_content(id, content) {
            eprintln!("[rustnotes] failed to save note {}: {err}", id.as_str());
            self.show_toast(format!("Save failed: {err}"), self.last_clock_secs);
        }
        self.mark_local_sync_dirty();
    }

    pub fn stage_note_edit(&mut self, id: &NoteId, content: &str) {
        self.update_in_memory_note(id, content);
        self.dirty_notes.insert(id.clone(), Instant::now());
        self.mark_local_sync_dirty();
    }

    pub fn flush_dirty_notes(&mut self) {
        self.dirty_wake_at = None;
        if self.dirty_notes.is_empty() {
            return;
        }
        let pending: Vec<NoteId> = self.dirty_notes.drain().map(|(id, _)| id).collect();
        let mut last_err: Option<String> = None;
        for id in pending {
            let content = self
                .ephemeral
                .iter()
                .find(|n| n.id == id)
                .or_else(|| self.slotted.iter().find(|n| n.id == id))
                .map(|n| n.content.as_str());
            if let Some(text) = content {
                if let Err(err) = self.store.update_note_content(&id, text) {
                    eprintln!("[rustnotes] failed to flush note {}: {err}", id.as_str());
                    last_err = Some(err.to_string());
                }
            }
        }
        if let Some(err) = last_err {
            self.show_toast(format!("Save failed: {err}"), self.last_clock_secs);
        }
    }

    pub fn mark_local_sync_dirty(&mut self) {
        self.last_local_mutation_secs = Some(self.last_clock_secs);
    }

    pub fn show_toast(&mut self, msg: impl Into<String>, now_secs: f64) {
        self.toast = Some((msg.into(), now_secs));
    }

    pub fn focus_active_editor(&mut self, tx: &mut Tx) {
        let key = if self.settings.split_screen && self.active_pane_is_secondary {
            SECONDARY_EDITOR_KEY
        } else {
            PRIMARY_EDITOR_KEY
        };
        tx.focus(key, false);
    }

    pub fn apply_pane_content_edit_with_selection(
        &mut self,
        is_secondary: bool,
        content: String,
        selection: (usize, usize),
    ) {
        let note_id = self.pane_note_id(is_secondary);
        {
            let old_text = self
                .ephemeral
                .iter()
                .find(|n| n.id == note_id)
                .or_else(|| self.slotted.iter().find(|n| n.id == note_id))
                .map(|n| n.content.as_str())
                .unwrap_or("");
            collect_removed_managed_images(old_text, &content, &mut self.protected_undo_images);
            let pane_text = if is_secondary {
                self.secondary_pane.edit.text.as_str()
            } else {
                self.primary_pane.edit.text.as_str()
            };
            collect_removed_managed_images(pane_text, &content, &mut self.protected_undo_images);
        }
        self.persist_note_by_id(&note_id, &content);
        let pane = if is_secondary {
            &mut self.secondary_pane
        } else {
            &mut self.primary_pane
        };
        pane.edit.replace_text_recorded(&content);
        let anchor = crate::ui::editor::clamp_char_boundary(&pane.edit.text, selection.0);
        let focus = crate::ui::editor::clamp_char_boundary(&pane.edit.text, selection.1);
        if anchor == focus {
            pane.edit.set_caret(focus);
        } else {
            pane.edit.set_selection(anchor, focus);
        }
        pane.ensure_parse_cache(&note_id, &self.settings, &self.currency_rates);
        if let Some(cached) = &pane.cached_parse {
            let is_code_note = cached.header.kind == Some(KeywordKind::Code);
            sync_editor_blocks_from_parsed(
                &mut pane.edit,
                is_code_note,
                &cached.doc,
                &cached.list_lines,
            );
        } else {
            sync_editor_blocks(&mut pane.edit, &self.settings);
        }
        pane.sync_cursor_tracking();
        self.refresh_pane_popovers(is_secondary);
        if self.find_bar.open {
            self.recompute_find_matches();
        }
    }

    pub fn apply_pane_content_edit(&mut self, is_secondary: bool, content: String, cursor_byte: usize) {
        self.apply_pane_content_edit_with_selection(
            is_secondary,
            content,
            (cursor_byte, cursor_byte),
        );
    }

    pub fn hide_chrome_for_editing(&mut self) {
        self.chrome_hidden_while_editing = true;
        self.chrome_hover_suppressed = true;
        self.chrome_suppress_origin = None;
        self.export_menu_open = false;
        self.image_nav_open = false;
    }

    pub fn reveal_chrome(&mut self) {
        self.chrome_hidden_while_editing = false;
        self.chrome_hover_suppressed = false;
        self.chrome_suppress_origin = None;
    }

    pub fn on_chrome_hover_change(&mut self, is_top: bool, hovered: bool) {
        if is_top {
            self.top_chrome_hovered = hovered;
        } else {
            self.bottom_chrome_hovered = hovered;
        }
        if hovered {
            self.chrome_hover_suppressed = false;
            self.chrome_suppress_origin = None;
        }
    }

    pub fn on_slot_bar_hover_change(&mut self, hovered: bool, now_secs: f64) {
        self.slot_bar.hovered = hovered;
        if hovered {
            self.chrome_hover_suppressed = false;
            self.chrome_suppress_origin = None;
            self.slot_bar.touch(now_secs);
        }
    }

    pub fn on_chrome_pointer_move(&mut self, is_top: bool, pos: [f32; 2]) {
        if !self.chrome_hover_suppressed {
            return;
        }
        match self.chrome_suppress_origin {
            None => {
                self.chrome_suppress_origin = Some(pos);
            }
            Some(origin) => {
                let dx = pos[0] - origin[0];
                let dy = pos[1] - origin[1];
                if dx * dx + dy * dy >= 16.0 {
                    self.chrome_hover_suppressed = false;
                    self.chrome_suppress_origin = None;
                    if is_top {
                        self.top_chrome_hovered = true;
                    } else {
                        self.bottom_chrome_hovered = true;
                    }
                }
            }
        }
    }

    pub fn top_chrome_visible(&self) -> bool {
        !self.chrome_hidden_while_editing
            || (self.top_chrome_hovered && !self.chrome_hover_suppressed)
    }

    pub fn bottom_chrome_visible(&self) -> bool {
        !self.chrome_hidden_while_editing
            || (self.bottom_chrome_hovered && !self.chrome_hover_suppressed)
            || self.export_menu_open
            || self.image_nav_open
            || self.autopaste.active
    }

    pub fn slot_bar_hidden_while_editing(&self) -> bool {
        self.chrome_hidden_while_editing
            && !(self.slot_bar.hovered && !self.chrome_hover_suppressed)
            && !(self.bottom_chrome_hovered && !self.chrome_hover_suppressed)
    }

    pub fn on_pane_text_changed(&mut self, is_secondary: bool, _tx: &mut Tx) {
        self.active_pane_is_secondary = is_secondary;
        self.hide_chrome_for_editing();
        let trigger_update = {
            let pane = if is_secondary {
                &mut self.secondary_pane
            } else {
                &mut self.primary_pane
            };
            pane.sync_cursor_tracking();
            apply_list_check_trigger(&pane.edit.text, pane.last_cursor_byte, &self.settings)
        };

        // Check `/x` trigger in list mode
        if let Some((updated, next_cur)) = trigger_update {
            let pane = if is_secondary {
                &mut self.secondary_pane
            } else {
                &mut self.primary_pane
            };
            pane.edit.amend_text(&updated);
            pane.edit.set_caret(next_cur);
        }

        let note_id = self.pane_note_id(is_secondary);
        {
            let old_text = if self.settings.split_screen {
                if is_secondary {
                    self.slotted[self.active_slot.get() as usize].content.as_str()
                } else {
                    self.ephemeral[self.ephemeral_idx.min(self.ephemeral.len() - 1)]
                        .content
                        .as_str()
                }
            } else if self.viewing_slotted {
                self.slotted[self.active_slot.get() as usize].content.as_str()
            } else {
                self.ephemeral[self.ephemeral_idx.min(self.ephemeral.len() - 1)]
                    .content
                    .as_str()
            };
            let pane = if is_secondary {
                &mut self.secondary_pane
            } else {
                &mut self.primary_pane
            };
            pane.update_parse_cache_for_edit(
                &note_id,
                old_text,
                &self.settings,
                &self.currency_rates,
            );
            if let Some(cached) = &pane.cached_parse {
                let is_code_note = cached.header.kind == Some(KeywordKind::Code);
                sync_editor_blocks_from_parsed(
                    &mut pane.edit,
                    is_code_note,
                    &cached.doc,
                    &cached.list_lines,
                );
            } else {
                sync_editor_blocks(&mut pane.edit, &self.settings);
            }
            pane.sync_cursor_tracking();
            pane.update_popovers_from_cache(&self.settings);
        }
        // Update in-memory note content in place (reusing String capacity) and mark dirty
        {
            let new_text = if is_secondary {
                self.secondary_pane.edit.text.as_str()
            } else {
                self.primary_pane.edit.text.as_str()
            };
            if let Some(n) = self.ephemeral.iter_mut().find(|n| n.id == note_id) {
                collect_removed_managed_images(&n.content, new_text, &mut self.protected_undo_images);
                n.content.clear();
                n.content.push_str(new_text);
                n.updated_at = Utc::now();
            } else if let Some(n) = self.slotted.iter_mut().find(|n| n.id == note_id) {
                collect_removed_managed_images(&n.content, new_text, &mut self.protected_undo_images);
                n.content.clear();
                n.content.push_str(new_text);
                n.updated_at = Utc::now();
            }
            self.dirty_notes.insert(note_id, Instant::now());
            self.mark_local_sync_dirty();
        }
        if self.find_bar.open {
            self.recompute_find_matches();
        }
    }

    pub fn on_pane_selection_changed(&mut self, is_secondary: bool) {
        self.active_pane_is_secondary = is_secondary;
        let pane = if is_secondary {
            &mut self.secondary_pane
        } else {
            &mut self.primary_pane
        };
        pane.sync_cursor_tracking();
        self.refresh_pane_popovers(is_secondary);
    }

    fn refresh_pane_popovers(&mut self, is_secondary: bool) {
        let pane = if is_secondary {
            &mut self.secondary_pane
        } else {
            &mut self.primary_pane
        };
        pane.update_popovers_from_cache(&self.settings);
    }

    pub fn toggle_checkbox_in_pane(&mut self, is_secondary: bool, line_idx: usize, _tx: &mut Tx) {
        let content = self.pane_note_content(is_secondary).to_owned();
        let header = parse_header(&content, &self.settings);
        let is_list_note = header.kind == Some(KeywordKind::List);
        let next = crate::engine::checklist::toggle_check_line(
            &content,
            line_idx,
            is_list_note,
            &self.settings,
        );
        if next != content {
            let cur = if is_secondary {
                self.secondary_pane.last_cursor_byte
            } else {
                self.primary_pane.last_cursor_byte
            };
            self.apply_pane_content_edit(is_secondary, next, cur);
        }
    }

    pub fn apply_slash_keyword_in_pane(
        &mut self,
        is_secondary: bool,
        kind: KeywordKind,
        _tx: &mut Tx,
    ) {
        let content = self.pane_note_content(is_secondary).to_owned();
        let (next, cur) = apply_slash_keyword_result(&content, kind, &self.settings);
        let pane = if is_secondary {
            &mut self.secondary_pane
        } else {
            &mut self.primary_pane
        };
        pane.slash_menu_open = false;
        self.apply_pane_content_edit(is_secondary, next, cur);
    }

    pub fn execute_extension_in_pane(
        &mut self,
        is_secondary: bool,
        trigger_rel: usize,
        cmd_name: &str,
        tx: &mut Tx,
    ) {
        let content = self.pane_note_content(is_secondary).to_owned();
        let cursor_byte = if is_secondary {
            self.secondary_pane.last_cursor_byte
        } else {
            self.primary_pane.last_cursor_byte
        };
        let (line_start, line_end) = line_bounds_at_byte(&content, cursor_byte);
        let current_line = &content[line_start..line_end];
        match self
            .extensions
            .execute(cmd_name, &[], current_line, &content, &self.settings)
        {
            Ok(exec) => {
                if exec.command_type == CommandType::OpenUrl {
                    let _ = tx.open_url(&exec.payload);
                }
                let (next, next_cur) = apply_extension_result(
                    &content,
                    cursor_byte,
                    trigger_rel,
                    exec.command_type,
                    &exec.payload,
                );
                let pane = if is_secondary {
                    &mut self.secondary_pane
                } else {
                    &mut self.primary_pane
                };
                pane.ext_menu_query = None;
                self.apply_pane_content_edit(is_secondary, next, next_cur);
            }
            Err(err) => {
                self.show_toast(format!("Extension error: {err}"), tx.t());
            }
        }
    }

    pub fn complete_math_var_in_pane(
        &mut self,
        is_secondary: bool,
        rel_start: usize,
        var_name: &str,
        _tx: &mut Tx,
    ) {
        let content = self.pane_note_content(is_secondary).to_owned();
        let cursor_byte = if is_secondary {
            self.secondary_pane.last_cursor_byte
        } else {
            self.primary_pane.last_cursor_byte
        };
        let (line_start, _) = line_bounds_at_byte(&content, cursor_byte);
        let replace_start = (line_start + rel_start).min(cursor_byte);
        let mut next = String::with_capacity(content.len() + var_name.len());
        next.push_str(&content[..replace_start]);
        next.push_str(var_name);
        next.push_str(&content[cursor_byte..]);
        let next_cur = replace_start + var_name.len();
        let pane = if is_secondary {
            &mut self.secondary_pane
        } else {
            &mut self.primary_pane
        };
        pane.var_autocomplete_prefix = None;
        self.apply_pane_content_edit(is_secondary, next, next_cur);
    }

    pub fn start_timer_command(&mut self, cmd: TimerCommand, now_secs: f64) {
        start_timer_from_cmd(cmd, &mut self.timer);
        self.timer_ui.last_tick_secs = Some(now_secs);
        self.timer_ui.alert_banner = None;
        self.show_toast("Timer started", now_secs);
    }

    pub fn toggle_autopaste(&mut self, delim: String, now_secs: f64) {
        if self.autopaste.active {
            self.autopaste.stop();
            self.show_toast("AutoPaste stopped", now_secs);
        } else {
            let initial_clip = arboard::Clipboard::new()
                .ok()
                .and_then(|mut cb| cb.get_text().ok());
            self.autopaste.activate(delim, initial_clip);
            self.last_autopaste_poll_secs = now_secs;
            self.show_toast("AutoPaste active", now_secs);
        }
    }

    /// Clean up the currently viewed ephemeral note if it is empty before leaving it.
    pub fn cleanup_empty_current_ephemeral(&mut self) {
        self.flush_dirty_notes();
        if self.ephemeral.len() <= 1 {
            return;
        }
        let idx = self.ephemeral_idx.min(self.ephemeral.len() - 1);
        if self.ephemeral[idx].is_empty() {
            let id = self.ephemeral[idx].id.clone();
            if self.store.delete_ephemeral_if_empty(&id).unwrap_or(false) {
                self.primary_pane.forget_saved_edit(&id);
                self.secondary_pane.forget_saved_edit(&id);
                if self.primary_pane.note_id.as_ref() == Some(&id) {
                    self.primary_pane.note_id = None;
                }
                self.ephemeral.remove(idx);
                if self.ephemeral_idx >= self.ephemeral.len() {
                    self.ephemeral_idx = self.ephemeral.len().saturating_sub(1);
                }
            }
        }
    }

    /// Step toward newer notes (`Cmd+[`). Stepping past index 0 creates a fresh note if note 0 has text.
    pub fn step_newer_or_create(&mut self) {
        self.flush_dirty_notes();
        if (self.viewing_slotted && !self.settings.split_screen)
            || (self.settings.split_screen && self.active_pane_is_secondary)
        {
            let cur = self.active_slot.get();
            let prev = if cur == 0 { 8 } else { cur - 1 };
            self.active_slot = SlotIndex::new(prev).unwrap();
            self.sync_panes_to_notes();
            if self.find_bar.open {
                self.recompute_find_matches();
            }
            return;
        }

        if self.ephemeral_idx == 0 {
            if !self.ephemeral[0].is_empty() {
                if let Ok(fresh) = self.store.create_ephemeral("") {
                    self.ephemeral.insert(0, fresh);
                    self.ephemeral_idx = 0;
                    self.active_pane_is_secondary = false;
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
                    self.primary_pane.forget_saved_edit(&leaving_id);
                    self.secondary_pane.forget_saved_edit(&leaving_id);
                    if self.primary_pane.note_id.as_ref() == Some(&leaving_id) {
                        self.primary_pane.note_id = None;
                    }
                    if let Some(pos) = self.ephemeral.iter().position(|n| n.id == leaving_id) {
                        self.ephemeral.remove(pos);
                        if pos < self.ephemeral_idx {
                            self.ephemeral_idx = self.ephemeral_idx.saturating_sub(1);
                        }
                    }
                }
            }
        }
        self.sync_panes_to_notes();
        if self.find_bar.open {
            self.recompute_find_matches();
        }
    }

    /// Step toward older notes (`Cmd+]`).
    /// If already on the last page and it has text, starts a fresh blank ephemeral note at the end.
    pub fn step_older_or_create(&mut self) {
        self.flush_dirty_notes();
        if (self.viewing_slotted && !self.settings.split_screen)
            || (self.settings.split_screen && self.active_pane_is_secondary)
        {
            let next = (self.active_slot.get() + 1) % 9;
            self.active_slot = SlotIndex::new(next).unwrap();
            self.sync_panes_to_notes();
            if self.find_bar.open {
                self.recompute_find_matches();
            }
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
                    self.primary_pane.forget_saved_edit(&leaving_id);
                    self.secondary_pane.forget_saved_edit(&leaving_id);
                    if self.primary_pane.note_id.as_ref() == Some(&leaving_id) {
                        self.primary_pane.note_id = None;
                    }
                    self.ephemeral.retain(|n| n.id != leaving_id);
                }
            }
            if let Some(new_idx) = self.ephemeral.iter().position(|n| n.id == target_id) {
                self.ephemeral_idx = new_idx;
            }
        } else if !self.ephemeral[self.ephemeral_idx].is_empty() {
            if let Ok(fresh) = self.store.create_ephemeral_at_end("") {
                self.ephemeral.push(fresh);
                self.ephemeral_idx = self.ephemeral.len() - 1;
                self.active_pane_is_secondary = false;
                self.primary_pane.request_focus = true;
                self.primary_pane.pending_cursor_placement = Some(CursorPlacement::Start);
            }
        }
        self.sync_panes_to_notes();
        if self.find_bar.open {
            self.recompute_find_matches();
        }
    }

    pub fn jump_to_front(&mut self) {
        self.flush_dirty_notes();
        if self.viewing_slotted && !self.settings.split_screen {
            self.active_slot = SlotIndex::ALL[0];
            self.sync_panes_to_notes();
            return;
        }
        if self.ephemeral_idx != 0 {
            self.cleanup_empty_current_ephemeral();
            self.ephemeral_idx = 0;
            self.sync_panes_to_notes();
        }
    }

    pub fn promote_current_ephemeral(&mut self) -> bool {
        self.flush_dirty_notes();
        if self.viewing_slotted && !self.settings.split_screen {
            return false;
        }
        let id = self.current_ephemeral().id.clone();
        if self.store.promote_to_front(&id).unwrap_or(false) {
            self.reload_notes();
            self.ephemeral_idx = 0;
            self.sync_panes_to_notes();
            self.mark_local_sync_dirty();
            return true;
        }
        false
    }

    pub fn swap_space(&mut self) {
        self.flush_dirty_notes();
        if self.settings.split_screen {
            self.active_pane_is_secondary = !self.active_pane_is_secondary;
            if self.find_bar.open {
                self.recompute_find_matches();
            }
            return;
        }
        if !self.viewing_slotted {
            self.cleanup_empty_current_ephemeral();
        }
        self.viewing_slotted = !self.viewing_slotted;
        self.sync_panes_to_notes();
        if self.find_bar.open {
            self.recompute_find_matches();
        }
    }

    pub fn select_slot(&mut self, slot: SlotIndex, tx: &mut Tx) {
        self.flush_dirty_notes();
        self.active_slot = slot;
        if self.settings.split_screen {
            self.active_pane_is_secondary = true;
        } else {
            self.viewing_slotted = true;
        }
        self.slot_bar.touch(tx.t());
        self.sync_panes_to_notes();
        self.focus_active_editor(tx);
    }

    pub fn toggle_split_screen(&mut self) {
        self.flush_dirty_notes();
        self.settings.split_screen = !self.settings.split_screen;
        self.save_settings();
        self.sync_panes_to_notes();
    }

    pub fn create_new_note_or_warn(&mut self, now_secs: f64) {
        self.flush_dirty_notes();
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
            self.sync_panes_to_notes();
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
            self.sync_panes_to_notes();
        }
    }

    pub fn open_note_by_id(&mut self, id: &NoteId) {
        self.flush_dirty_notes();
        if let Some(pos) = self.ephemeral.iter().position(|n| &n.id == id) {
            if !self.viewing_slotted && pos != self.ephemeral_idx {
                let leaving_id = self.ephemeral[self.ephemeral_idx].id.clone();
                if self.ephemeral[self.ephemeral_idx].is_empty() && self.ephemeral.len() > 1 {
                    if self
                        .store
                        .delete_ephemeral_if_empty(&leaving_id)
                        .unwrap_or(false)
                    {
                        self.primary_pane.forget_saved_edit(&leaving_id);
                        self.secondary_pane.forget_saved_edit(&leaving_id);
                        if self.primary_pane.note_id.as_ref() == Some(&leaving_id) {
                            self.primary_pane.note_id = None;
                        }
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
        self.sync_panes_to_notes();
    }

    pub fn delete_ephemeral_note(&mut self, id: &NoteId) {
        self.flush_dirty_notes();
        if self.store.delete_to_void(id).unwrap_or(false) {
            self.reload_notes();
            if self.find_bar.open {
                self.recompute_find_matches();
            }
            self.mark_local_sync_dirty();
        }
    }

    pub fn deletable_current_note_id(&self) -> Option<NoteId> {
        let focused_is_ephemeral = if self.settings.split_screen {
            !self.active_pane_is_secondary
        } else {
            !self.viewing_slotted
        };
        focused_is_ephemeral.then(|| self.current_ephemeral().id.clone())
    }

    pub fn request_delete_current_note(&mut self, now_secs: f64, tx: &mut Tx) -> bool {
        let Some(id) = self.deletable_current_note_id() else {
            return false;
        };
        self.export_menu_open = false;
        if self.settings.suppress_delete_warning {
            self.delete_ephemeral_note(&id);
            self.show_toast("Moved note to The Void", now_secs);
            self.focus_active_editor(tx);
        } else {
            self.confirm_delete_id = Some(id);
        }
        true
    }

    pub fn confirm_pending_delete(&mut self, now_secs: f64, tx: &mut Tx) -> bool {
        let Some(id) = self.confirm_delete_id.take() else {
            return false;
        };
        self.delete_ephemeral_note(&id);
        self.show_toast("Moved note to The Void", now_secs);
        self.focus_active_editor(tx);
        true
    }

    pub fn cancel_pending_delete(&mut self, tx: &mut Tx) -> bool {
        if self.confirm_delete_id.take().is_none() {
            return false;
        }
        self.focus_active_editor(tx);
        true
    }

    pub fn open_void_modal(&mut self) {
        self.export_menu_open = false;
        self.void_notes_cache = self.store.list_void().unwrap_or_default();
        self.void_modal.open = true;
        self.void_modal.confirm_empty = false;
        self.void_modal.selected_idx = 0;
    }

    pub fn restore_from_void(&mut self, id: &NoteId, now_secs: f64) {
        if self.store.restore_from_void(id).ok().flatten().is_some() {
            self.reload_notes();
            self.open_note_by_id(id);
            self.void_modal.selected_idx = self
                .void_modal
                .selected_idx
                .min(self.void_notes_cache.len().saturating_sub(1));
            self.void_modal.open = false;
            self.void_modal.confirm_empty = false;
            self.mark_local_sync_dirty();
            self.show_toast("Restored note from The Void", now_secs);
        }
    }

    pub fn cleanup_orphan_images(&self) -> usize {
        if self.pending_image_imports > 0 {
            return 0;
        }
        let images_dir = self.data_dir.join(IMAGES_DIR_NAME);
        let has_any_image_files = std::fs::read_dir(&images_dir)
            .ok()
            .is_some_and(|mut rd| rd.any(|e| e.ok().is_some()));
        if !has_any_image_files {
            return 0;
        }
        let mut keep = HashSet::new();
        for note in &self.ephemeral {
            if note.content.contains("![") {
                keep.extend(extract_managed_image_filenames(&note.content));
            }
        }
        for note in &self.slotted {
            if note.content.contains("![") {
                keep.extend(extract_managed_image_filenames(&note.content));
            }
        }
        for note in &self.void_notes_cache {
            if note.content.contains("![") {
                keep.extend(extract_managed_image_filenames(&note.content));
            }
        }
        keep.extend(extract_managed_image_filenames(&self.primary_pane.edit.text));
        keep.extend(extract_managed_image_filenames(
            &self.secondary_pane.edit.text,
        ));
        for text in self.primary_pane.saved_edit_texts() {
            keep.extend(extract_managed_image_filenames(text));
        }
        for text in self.secondary_pane.saved_edit_texts() {
            keep.extend(extract_managed_image_filenames(text));
        }
        keep.extend(self.protected_undo_images.iter().cloned());
        crate::storage::cleanup_orphan_images(&self.data_dir, &keep)
    }

    pub fn destroy_void_note(&mut self, id: &NoteId, now_secs: f64) {
        if self.store.destroy_from_void(id).unwrap_or(false) {
            self.primary_pane.forget_saved_edit(id);
            self.secondary_pane.forget_saved_edit(id);
            self.void_notes_cache = self.store.list_void().unwrap_or_default();
            self.void_modal.selected_idx = self
                .void_modal
                .selected_idx
                .min(self.void_notes_cache.len().saturating_sub(1));
            self.cleanup_orphan_images();
            self.mark_local_sync_dirty();
            self.show_toast("Permanently destroyed note", now_secs);
        }
    }

    pub fn empty_void_all(&mut self, now_secs: f64) {
        for note in &self.void_notes_cache {
            self.primary_pane.forget_saved_edit(&note.id);
            self.secondary_pane.forget_saved_edit(&note.id);
        }
        let count = self.store.empty_void().unwrap_or(0);
        self.void_notes_cache.clear();
        self.void_modal.selected_idx = 0;
        self.void_modal.confirm_empty = false;
        self.cleanup_orphan_images();
        self.mark_local_sync_dirty();
        self.show_toast(format!("Emptied {count} note(s) from The Void"), now_secs);
    }

    pub fn create_note_from_search(&mut self, content: &str, tx: &mut Tx) {
        self.flush_dirty_notes();
        if let Ok(fresh) = self.store.create_ephemeral(content) {
            self.ephemeral.insert(0, fresh);
            self.ephemeral_idx = 0;
            self.viewing_slotted = false;
            self.active_pane_is_secondary = false;
            self.search_pane.close();
            self.sync_panes_to_notes();
            self.mark_local_sync_dirty();
            self.focus_active_editor(tx);
        }
    }

    pub fn recompute_find_matches(&mut self) {
        let content = self.current_focused_note().content.clone();
        self.find_bar.recompute(&content);
    }

    pub fn find_step_next(&mut self) {
        if let Some(range) = self.find_bar.step_next() {
            let is_sec = self.settings.split_screen && self.active_pane_is_secondary;
            let pane = if is_sec {
                &mut self.secondary_pane
            } else {
                &mut self.primary_pane
            };
            pane.edit.set_selection(range.start, range.end);
            pane.sync_cursor_tracking();
        }
    }

    pub fn find_step_prev(&mut self) {
        if let Some(range) = self.find_bar.step_prev() {
            let is_sec = self.settings.split_screen && self.active_pane_is_secondary;
            let pane = if is_sec {
                &mut self.secondary_pane
            } else {
                &mut self.primary_pane
            };
            pane.edit.set_selection(range.start, range.end);
            pane.sync_cursor_tracking();
        }
    }

    pub fn find_replace_current(&mut self) {
        let Some(range) = self.find_bar.active_match() else {
            return;
        };
        let is_sec = self.settings.split_screen && self.active_pane_is_secondary;
        let content = self.pane_note_content(is_sec).to_owned();
        let rep = self.find_bar.replacement().to_owned();
        let next = replace_one(&content, range.clone(), &rep);
        let cur = range.start + rep.len();
        self.apply_pane_content_edit(is_sec, next, cur);
        self.recompute_find_matches();
    }

    pub fn find_replace_all(&mut self) {
        let is_sec = self.settings.split_screen && self.active_pane_is_secondary;
        let content = self.pane_note_content(is_sec).to_owned();
        let query = self.find_bar.query();
        let rep = self.find_bar.replacement().to_owned();
        if let Ok((next, count)) = replace_all(&content, &query, &rep) {
            if count > 0 {
                let len = next.len();
                self.apply_pane_content_edit(is_sec, next, len);
                self.recompute_find_matches();
                self.show_toast(format!("Replaced {count} match(es)"), self.last_clock_secs);
            }
        }
    }

    pub fn open_settings_tab(&mut self, tab: SettingsTab) {
        let was_open = self.settings_ui.open;
        self.export_menu_open = false;
        self.timer_ui.fullscreen = false;
        self.settings_ui.tab = tab;
        self.settings_ui.open = true;
        if !was_open {
            self.settings_ui.sync_show_token = false;
        }
        self.settings_ui.backups = list_backups(&self.data_dir.join("backups")).unwrap_or_default();
        if tab == SettingsTab::Appearance {
            self.fonts.ensure_system_fonts_loaded();
        } else if tab == SettingsTab::Sync {
            self.refresh_sync_ui_meta();
        }
    }

    pub fn open_settings(&mut self) {
        self.open_settings_tab(self.settings_ui.tab);
    }

    pub fn sync_runtime_fonts(&mut self, tx: &mut Tx) -> bool {
        let mut changed = self
            .fonts
            .register_pending_custom_fonts(|bytes| tx.add_font(bytes));
        let desired = note_font_stack(&self.settings.font_family);
        if self.applied_font_stack.as_deref() != Some(desired.as_str()) {
            tx.set_font_families(DEFAULT_FONT_FAMILY, &desired);
            self.applied_font_stack = Some(desired);
            changed = true;
        }
        changed
    }

    pub fn select_font_family(&mut self, family: impl Into<String>, tx: &mut Tx) {
        let raw = family.into();
        let trimmed = raw.trim();
        let next = if trimmed.is_empty() {
            DEFAULT_FONT_FAMILY.to_owned()
        } else {
            trimmed.to_owned()
        };
        self.settings.font_family = next;
        self.save_settings();
        self.sync_runtime_fonts(tx);
    }

    pub fn reset_font_family(&mut self, tx: &mut Tx) {
        self.select_font_family(DEFAULT_FONT_FAMILY, tx);
        self.show_toast(format!("Reset font to {DEFAULT_FONT_FAMILY}"), tx.t());
    }

    pub fn pick_font_files_to_import(&mut self, tx: &mut Tx) {
        let opts = FileDialogOptions::new()
            .filter("Fonts", SUPPORTED_FONT_EXTENSIONS)
            .confirm_label("Import");
        tx.open_files(opts, move |s: &mut RustNotesApp, res, tx| match res {
            Ok(Some(paths)) if !paths.is_empty() => {
                s.import_font_files(&paths, tx);
            }
            Ok(_) => {}
            Err(err) => {
                s.show_toast(format!("Couldn't open font picker: {err}"), tx.t());
            }
        });
    }

    pub fn import_font_files(&mut self, paths: &[PathBuf], tx: &mut Tx) -> usize {
        let mut imported_count = 0usize;
        let mut first_family: Option<String> = None;
        let mut last_err: Option<String> = None;

        for path in paths {
            match self
                .fonts
                .import_font_file(path, |bytes| tx.add_font(bytes))
            {
                Ok(families) => {
                    imported_count += 1;
                    if first_family.is_none() {
                        first_family = families.into_iter().next();
                    }
                }
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }

        if let Some(family) = first_family {
            self.select_font_family(family.clone(), tx);
            let label = font_display_name(&family);
            let msg = if imported_count == 1 {
                format!("Added font '{label}'")
            } else {
                format!("Added {imported_count} font files — using '{label}'")
            };
            self.show_toast(msg, tx.t());
        } else if let Some(err) = last_err {
            self.show_toast(format!("Couldn't import font: {err}"), tx.t());
        }

        imported_count
    }

    pub fn remove_custom_font(&mut self, family: &str, tx: &mut Tx) {
        let removed = self.fonts.remove_custom_font_family(family);
        if removed == 0 {
            return;
        }
        if self.settings.font_family.eq_ignore_ascii_case(family) {
            self.select_font_family(DEFAULT_FONT_FAMILY, tx);
        }
        if !self.fonts.has_custom_fonts() && self.settings_ui.font_filter == FontFilter::Custom {
            self.settings_ui.font_filter = FontFilter::All;
        }
        self.show_toast(format!("Removed font '{family}'"), tx.t());
    }

    pub fn start_update_check(&mut self, manual: bool) {
        if matches!(
            self.update_state,
            UpdateState::Checking | UpdateState::Installing(_) | UpdateState::ReadyToRestart(_)
        ) {
            return;
        }
        if manual
            || matches!(
                self.update_state,
                UpdateState::Idle | UpdateState::Failed { .. } | UpdateState::UpToDate { .. }
            )
        {
            self.update_state = UpdateState::Checking;
        }
        let tx = self.update_tx.clone();
        let handle = self.app_handle.clone();
        let api_url = self
            .update_api_url
            .clone()
            .unwrap_or_else(resolved_releases_api_url);
        std::thread::spawn(move || {
            let result = check_for_update_at(&api_url).map_err(|e| e.to_string());
            let _ = tx.send(UpdateEvent::CheckCompleted { manual, result });
            if let Some(h) = handle {
                h.update(|_, tx| tx.request_poll());
            }
        });
    }

    pub fn start_update_install(&mut self) {
        let UpdateState::Available(update) = self.update_state.clone() else {
            return;
        };
        self.update_state = UpdateState::Installing(update.clone());
        let tx = self.update_tx.clone();
        let handle = self.app_handle.clone();
        let data_dir = self.data_dir.clone();
        let release_url = update.html_url.clone();
        std::thread::spawn(move || {
            let result = InstallTarget::detect_current_exe()
                .and_then(|target| install_update(&update, &data_dir, &target))
                .map_err(|e| e.to_string());
            let _ = tx.send(UpdateEvent::InstallCompleted {
                release_url,
                result,
            });
            if let Some(h) = handle {
                h.update(|_, tx| tx.request_poll());
            }
        });
    }

    pub fn apply_update_event(&mut self, ev: UpdateEvent, now_secs: f64, tx: &mut Tx) -> bool {
        match ev {
            UpdateEvent::CheckCompleted { manual, result } => match result {
                Ok(UpdateCheckOutcome::Available(update)) => {
                    let ver = update.version.clone();
                    self.update_state = UpdateState::Available(update);
                    self.show_toast(format!("Update v{ver} available"), now_secs);
                    true
                }
                Ok(UpdateCheckOutcome::UpToDate { current }) => {
                    self.update_state = UpdateState::UpToDate {
                        checked_version: current.clone(),
                    };
                    if manual {
                        self.show_toast(format!("RustNotes v{current} is up to date"), now_secs);
                    }
                    true
                }
                Err(message) => {
                    if manual {
                        self.show_toast(format!("Update check failed: {message}"), now_secs);
                        self.update_state = UpdateState::Failed {
                            message,
                            release_url: RELEASES_PAGE_URL.to_owned(),
                        };
                    } else {
                        if self.debug_log {
                            eprintln!("[rustnotes] background update check failed: {message}");
                        }
                        self.update_state = UpdateState::Idle;
                    }
                    true
                }
            },
            UpdateEvent::InstallCompleted {
                release_url,
                result,
            } => match result {
                Ok(installed) => {
                    let ver = installed.version.clone();
                    let sock = self.data_dir.join("ipc.sock");
                    let relaunch = spawn_relaunch_helper(
                        &installed,
                        std::process::id(),
                        Some(&sock),
                        self.custom_data_dir.as_deref(),
                    );
                    self.update_state = UpdateState::ReadyToRestart(installed);
                    match relaunch {
                        Ok(()) => {
                            tx.quit();
                        }
                        Err(err) => {
                            if self.debug_log {
                                eprintln!("[rustnotes] relaunch helper failed: {err}");
                            }
                            self.show_toast(
                                format!("Update installed. Restart RustNotes to use v{ver}."),
                                now_secs,
                            );
                        }
                    }
                    true
                }
                Err(message) => {
                    self.show_toast(format!("Update failed: {message}"), now_secs);
                    self.update_state = UpdateState::Failed {
                        message,
                        release_url,
                    };
                    true
                }
            },
        }
    }

    fn drain_update_events(&mut self, now_secs: f64, tx: &mut Tx) -> bool {
        let mut pending = Vec::new();
        while let Ok(ev) = self.update_rx.try_recv() {
            pending.push(ev);
        }
        if pending.is_empty() {
            return false;
        }
        let mut dirty = false;
        for ev in pending {
            if self.apply_update_event(ev, now_secs, tx) {
                dirty = true;
            }
        }
        dirty
    }

    pub fn refresh_sync_ui_meta(&mut self) {
        self.settings_ui.sync_device_id = self.store.device_id().unwrap_or_default();
        self.settings_ui.sync_pending_count = self.store.pending_sync_count().unwrap_or(0);
        self.settings_ui.sync_last_at = self.store.last_sync_at().ok().flatten();
    }

    pub fn start_sync(&mut self, manual: bool) {
        self.flush_dirty_notes();
        if manual {
            self.sync_followup_attempts = 0;
            self.sync_followup_at_secs = None;
        }
        if self.sync_in_flight {
            self.sync_followup_needed = true;
            return;
        }
        let cfg = match SyncConfig::from_settings(&self.settings) {
            Ok(cfg) => cfg,
            Err(err) => {
                if manual {
                    let msg = err.to_string();
                    self.sync_state = SyncState::Error(msg.clone());
                    self.show_toast(msg, self.last_clock_secs);
                }
                return;
            }
        };

        let batch = match prepare_sync_batch(&mut self.store, &self.data_dir, &cfg) {
            Ok(b) => b,
            Err(err) => {
                let msg = err.to_string();
                self.sync_state = SyncState::Error(msg.clone());
                if manual {
                    self.show_toast(format!("Sync error: {msg}"), self.last_clock_secs);
                }
                return;
            }
        };

        self.sync_in_flight = true;
        self.sync_followup_needed = false;
        self.sync_followup_at_secs = None;
        self.last_local_mutation_secs = None;
        self.last_sync_poll_secs = self.last_clock_secs;
        self.sync_state = SyncState::Syncing;

        let tx = self.sync_tx.clone();
        let handle = self.app_handle.clone();
        let data_dir = self.data_dir.clone();
        std::thread::spawn(move || {
            let result = execute_sync_batch(batch, &data_dir).map_err(|e| e.to_string());
            let _ = tx.send(SyncEvent::Completed {
                manual,
                result: Box::new(result),
            });
            if let Some(h) = handle {
                h.update(|_, tx| tx.request_poll());
            }
        });
    }

    pub fn start_sync_health_check(&mut self) {
        if self.sync_in_flight {
            return;
        }
        let cfg = match SyncConfig::from_settings_ignoring_gate(&self.settings) {
            Ok(cfg) => cfg,
            Err(err) => {
                let msg = err.to_string();
                self.settings_ui.sync_health_status = Some(format!("Check failed: {msg}"));
                self.show_toast(msg, self.last_clock_secs);
                return;
            }
        };
        let device_id = self.store.device_id().unwrap_or_default();
        self.sync_in_flight = true;
        self.sync_state = SyncState::Testing;
        self.settings_ui.sync_health_status = Some("Connecting…".to_owned());

        let tx = self.sync_tx.clone();
        let handle = self.app_handle.clone();
        std::thread::spawn(move || {
            let result = test_connection(&cfg, &device_id).map_err(|e| e.to_string());
            let _ = tx.send(SyncEvent::HealthChecked { result });
            if let Some(h) = handle {
                h.update(|_, tx| tx.request_poll());
            }
        });
    }

    pub fn reset_and_resync(&mut self, now_secs: f64) {
        if let Err(err) = self.store.reset_sync_state() {
            self.show_toast(format!("Reset failed: {err}"), now_secs);
            return;
        }
        self.refresh_sync_ui_meta();
        if self.settings.privacy_allow_sync {
            self.show_toast("Reset sync cursor — starting full sync…", now_secs);
            self.start_sync(true);
        } else {
            self.show_toast("Sync cursor reset (enable Cloud Sync to run)", now_secs);
        }
    }

    fn reload_notes_preserving_focus(&mut self, remote_changed_ids: &[NoteId]) {
        self.flush_dirty_notes();
        let prev_eph_id = self.ephemeral.get(self.ephemeral_idx).map(|n| n.id.clone());
        if let Ok(mut eph) = self.store.list_ephemeral() {
            if eph.is_empty() {
                if let Ok(fresh) = self.store.create_ephemeral("") {
                    eph.push(fresh);
                }
            }
            self.ephemeral = eph;
            if let Some(prev_id) = prev_eph_id {
                if let Some(pos) = self.ephemeral.iter().position(|n| n.id == prev_id) {
                    self.ephemeral_idx = pos;
                } else {
                    self.ephemeral_idx = self.ephemeral_idx.min(self.ephemeral.len() - 1);
                }
            } else {
                self.ephemeral_idx = 0;
            }
        }
        if let Ok(sl) = self.store.list_slotted() {
            self.slotted = sl;
        }
        if let Ok(v) = self.store.list_void() {
            self.void_notes_cache = v;
        }

        for id in remote_changed_ids {
            self.primary_pane.forget_saved_edit(id);
            self.secondary_pane.forget_saved_edit(id);
        }

        // Only re-bind panes whose note changed remotely or whose ID is no longer bound,
        // avoiding unnecessary cursor disruption while typing.
        let primary_id = self.pane_note_id(false);
        let primary_needs_rebind = self.primary_pane.note_id.as_ref() != Some(&primary_id)
            || remote_changed_ids.iter().any(|id| id == &primary_id);
        if primary_needs_rebind {
            let content = self.pane_note_content(false).to_owned();
            self.primary_pane
                .bind_note(&primary_id, &content, &self.settings, &self.currency_rates);
        }
        if self.settings.split_screen {
            let sec_id = self.pane_note_id(true);
            let sec_needs_rebind = self.secondary_pane.note_id.as_ref() != Some(&sec_id)
                || remote_changed_ids.iter().any(|id| id == &sec_id);
            if sec_needs_rebind {
                let content = self.pane_note_content(true).to_owned();
                self.secondary_pane
                    .bind_note(&sec_id, &content, &self.settings, &self.currency_rates);
            }
        }
    }

    fn drain_sync_events(&mut self, now_secs: f64) -> bool {
        let mut pending = Vec::new();
        while let Ok(ev) = self.sync_rx.try_recv() {
            pending.push(ev);
        }
        if pending.is_empty() {
            return false;
        }
        let mut dirty = false;
        for ev in pending {
            self.sync_in_flight = false;
            dirty = true;
            match ev {
                SyncEvent::HealthChecked { result } => match result {
                    Ok(health) => {
                        let r2 = if health.r2_enabled {
                            "R2 images enabled"
                        } else {
                            "R2 images not configured (text-only sync)"
                        };
                        let msg = format!(
                            "Connected (v{}, user '{}', {r2})",
                            health.version, health.user_id
                        );
                        self.settings_ui.sync_health_status = Some(msg.clone());
                        self.sync_state = SyncState::Idle;
                        self.show_toast("Sync connection OK", now_secs);
                    }
                    Err(err) => {
                        self.settings_ui.sync_health_status = Some(format!("Failed: {err}"));
                        self.sync_state = SyncState::Error(err.clone());
                        self.show_toast(format!("Connection failed: {err}"), now_secs);
                    }
                },
                SyncEvent::Completed { manual, result } => match *result {
                    Ok(resp) => {
                        const MAX_SYNC_FOLLOWUP_ATTEMPTS: u8 = 3;
                        const SYNC_FOLLOWUP_COOLDOWN_SECS: f64 = 1.0;

                        if self.debug_log && !resp.rejected_non_conflict.is_empty() {
                            eprintln!(
                                "[rustnotes] sync non-conflict rejections: {:?}",
                                resp.rejected_non_conflict
                            );
                        }
                        if self.debug_log && !resp.skipped_images.is_empty() {
                            eprintln!(
                                "[rustnotes] sync skipped images: {:?}",
                                resp.skipped_images
                            );
                        }
                        for fname in &resp.downloaded_images {
                            let img_path = self.data_dir.join(IMAGES_DIR_NAME).join(fname);
                            self.images.invalidate(&img_path);
                        }
                        self.flush_dirty_notes();
                        match commit_sync_batch(&mut self.store, &resp) {
                            Ok(summary) => {
                                if summary.pulled > 0
                                    || summary.conflicts > 0
                                    || summary.images_downloaded > 0
                                {
                                    self.reload_notes_preserving_focus(&summary.remote_changed_ids);
                                }
                                if resp.had_conflicts || summary.conflicts > 0 {
                                    if self.sync_followup_attempts < MAX_SYNC_FOLLOWUP_ATTEMPTS {
                                        self.sync_followup_attempts += 1;
                                        self.sync_followup_needed = true;
                                        self.sync_followup_at_secs =
                                            Some(now_secs + SYNC_FOLLOWUP_COOLDOWN_SECS);
                                    } else {
                                        self.sync_followup_needed = false;
                                        self.sync_followup_at_secs = None;
                                    }
                                } else {
                                    self.sync_followup_attempts = 0;
                                    self.sync_followup_at_secs = None;
                                }
                                if manual {
                                    let msg = if summary.pushed == 0
                                        && summary.pulled == 0
                                        && summary.images_uploaded == 0
                                        && summary.images_downloaded == 0
                                    {
                                        "Notes already up to date".to_owned()
                                    } else {
                                        format!(
                                            "Synced ({} up, {} down{})",
                                            summary.pushed,
                                            summary.pulled,
                                            if summary.conflicts > 0 {
                                                format!(", {} conflict copy", summary.conflicts)
                                            } else {
                                                String::new()
                                            }
                                        )
                                    };
                                    self.show_toast(msg, now_secs);
                                }
                                self.sync_state = SyncState::Synced(summary);
                                self.refresh_sync_ui_meta();
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                self.sync_followup_needed = false;
                                self.sync_followup_at_secs = None;
                                self.sync_state = SyncState::Error(msg.clone());
                                if manual {
                                    self.show_toast(format!("Sync commit error: {msg}"), now_secs);
                                }
                            }
                        }
                    }
                    Err(err) => {
                        if self.debug_log {
                            eprintln!("[rustnotes] sync error: {err}");
                        }
                        self.sync_followup_needed = false;
                        self.sync_followup_at_secs = None;
                        self.sync_state = SyncState::Error(err.clone());
                        if manual {
                            self.show_toast(format!("Sync failed: {err}"), now_secs);
                        }
                        self.refresh_sync_ui_meta();
                    }
                },
            }
        }
        dirty
    }

    pub fn backup_now(&mut self, now_secs: f64) {
        self.flush_dirty_notes();
        let db_path = self.data_dir.join("notes.db");
        let backups_dir = self.data_dir.join("backups");
        match create_backup(&db_path, &backups_dir, self.settings.backups_to_keep) {
            Ok(path) => {
                self.settings_ui.backups = list_backups(&backups_dir).unwrap_or_default();
                self.last_backup_at = self.settings_ui.backups.first().map(|b| b.modified);
                self.show_toast(
                    format!(
                        "Backup saved: {}",
                        path.file_name().and_then(|s| s.to_str()).unwrap_or("ok")
                    ),
                    now_secs,
                );
            }
            Err(e) => self.show_toast(format!("Backup failed: {e}"), now_secs),
        }
    }

    pub fn restore_backup_path(&mut self, backup_path: &Path, now_secs: f64) {
        self.flush_dirty_notes();
        if let Err(e) = validate_sqlite_backup(backup_path) {
            self.show_toast(format!("Restore failed: {e}"), now_secs);
            return;
        }

        let db_path = self.data_dir.join("notes.db");
        let backups_dir = self.data_dir.join("backups");

        if let Ok(placeholder) = NoteStore::open_in_memory() {
            self.store = placeholder;
        }

        match restore_backup(
            backup_path,
            &db_path,
            &backups_dir,
            self.settings.backups_to_keep,
        ) {
            Ok(_) => {
                match NoteStore::open(&db_path) {
                    Ok(reopened) => {
                        self.store = reopened;
                    }
                    Err(e) => {
                        self.show_toast(format!("Restore failed to reopen database: {e}"), now_secs);
                        return;
                    }
                }
                if let Ok(entries) = std::fs::read_dir(self.data_dir.join(IMAGES_DIR_NAME)) {
                    for entry in entries.flatten() {
                        self.images.invalidate(&entry.path());
                    }
                }
                self.primary_pane.clear_saved_edits();
                self.secondary_pane.clear_saved_edits();
                self.primary_pane.note_id = None;
                self.secondary_pane.note_id = None;
                self.reload_notes();
                if let Ok(s) = self.store.load_settings() {
                    self.settings = s;
                }
                self.settings_ui.backups = list_backups(&backups_dir).unwrap_or_default();
                self.last_backup_at = self.settings_ui.backups.first().map(|b| b.modified);
                self.show_toast("Restored backup", now_secs);
            }
            Err(e) => {
                if let Ok(reopened) = NoteStore::open(&db_path) {
                    self.store = reopened;
                }
                self.show_toast(format!("Restore failed: {e}"), now_secs);
            }
        }
    }

    pub fn refresh_currency_rates(&mut self, now_secs: f64) {
        match fetch_daily_rates(&self.settings) {
            Ok(rates) => {
                let n = rates.len();
                let now = Utc::now();
                let _ = self.store.save_currency_rates(&rates, now);
                self.currency_rates = rates;
                self.currency_updated_at = Some(now);
                self.settings_ui.currency_status = Some(format!("Loaded {n} rates"));
                self.show_toast(format!("Updated {n} currency rates"), now_secs);
            }
            Err(e) => {
                let msg = format!("{e}");
                self.settings_ui.currency_status = Some(msg.clone());
                self.show_toast(msg, now_secs);
            }
        }
    }

    /// Evaluate `new_note_after` focus-loss policy when focus returns.
    pub fn check_focus_regained(&mut self, now: DateTime<Utc>) -> bool {
        self.flush_dirty_notes();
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
            self.sync_panes_to_notes();
            return true;
        }
        false
    }

    /// Apply a URL scheme action against live state and return the reply payload for IPC.
    pub fn apply_url_action(
        &mut self,
        action: &UrlAction,
    ) -> Result<(UrlActionOutcome, String), String> {
        self.flush_dirty_notes();
        let outcome = execute_url_action(action, &mut self.store)?;
        match &outcome {
            UrlActionOutcome::Opened => {
                self.window_visible = true;
                if let Some(wh) = &self.window_handle {
                    wh.show();
                    wh.focus();
                }
                Ok((outcome, r#"{"status":"opened"}"#.to_owned()))
            }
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
                if let Some(wh) = &self.window_handle {
                    wh.set_always_on_top(self.settings.pinned);
                }
                Ok((
                    outcome,
                    format!(r#"{{"status":"ok","pinned":{}}}"#, self.settings.pinned),
                ))
            }
            UrlActionOutcome::ToggleVisibility => {
                self.window_visible = !self.window_visible;
                if let Some(wh) = &self.window_handle {
                    wh.set_visible(self.window_visible);
                    if self.window_visible {
                        wh.focus();
                    }
                }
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

    pub fn export_current_note(&mut self, dest: ExportDestination, now_secs: f64) {
        self.flush_dirty_notes();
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

    pub fn export_all_zip(&mut self, now_secs: f64) {
        self.flush_dirty_notes();
        let mut all = self.ephemeral.clone();
        all.extend(self.slotted.clone());
        let path = self.data_dir.join("exports").join(format!(
            "rustnotes-all-{}.zip",
            Local::now().format("%Y%m%d-%H%M%S")
        ));
        match export_all_to_zip_full(
            &all,
            &self.void_notes_cache,
            &path,
            Some(&self.data_dir),
            &self.settings,
        ) {
            Ok(n) => self.show_toast(format!("Exported {n} notes to {}", path.display()), now_secs),
            Err(e) => self.show_toast(format!("ZIP export failed: {e}"), now_secs),
        }
    }

    pub fn insert_text_into_active_note(&mut self, snippet: &str, delimiter: &str) {
        let is_sec = self.settings.split_screen && self.active_pane_is_secondary;
        let mut updated = self.pane_note_content(is_sec).to_owned();
        if !updated.is_empty() && !delimiter.is_empty() && !updated.ends_with(delimiter) {
            updated.push_str(delimiter);
        }
        updated.push_str(snippet);
        let len = updated.len();
        self.apply_pane_content_edit(is_sec, updated, len);
    }

    pub fn set_image_waker(&mut self, waker: Waker) {
        self.image_waker = Some(waker.clone());
        self.images = AppImageCache::new(waker);
    }

    fn ui_wake_handle(&self) -> UiWakeHandle {
        UiWakeHandle {
            waker: self.image_waker.clone(),
            app_handle: self.app_handle.clone(),
        }
    }

    fn wake_ui(&self) {
        self.ui_wake_handle().wake();
    }

    fn pane_for_note(&self, target_note_id: &NoteId, preferred_secondary: bool) -> Option<bool> {
        if self.settings.split_screen {
            if self.pane_note_id(preferred_secondary) == *target_note_id {
                Some(preferred_secondary)
            } else if self.pane_note_id(!preferred_secondary) == *target_note_id {
                Some(!preferred_secondary)
            } else {
                None
            }
        } else if self.pane_note_id(false) == *target_note_id {
            Some(false)
        } else {
            None
        }
    }

    fn note_content_by_id(&self, id: &NoteId) -> Option<&str> {
        self.ephemeral
            .iter()
            .find(|n| &n.id == id)
            .or_else(|| self.slotted.iter().find(|n| &n.id == id))
            .map(|n| n.content.as_str())
    }

    fn capture_pane_cursor(&mut self, is_secondary: bool) -> (NoteId, usize, Option<(usize, usize)>) {
        let target_note_id = self.pane_note_id(is_secondary);
        let pane = if is_secondary {
            &mut self.secondary_pane
        } else {
            &mut self.primary_pane
        };
        pane.sync_cursor_tracking();
        (target_note_id, pane.last_cursor_byte, pane.last_selection)
    }

    fn apply_background_result(&mut self, result: BackgroundWorkResult, now_secs: f64) {
        self.pending_bg_jobs = self.pending_bg_jobs.saturating_sub(1);
        match result {
            BackgroundWorkResult::Ocr {
                target_note_id,
                is_secondary,
                insert_after_byte,
                source_label,
                result,
            } => match result {
                Ok(extracted) if !extracted.is_empty() => {
                    let format_ocr_edit = |content: &str| -> (String, usize) {
                        match insert_after_byte {
                            Some(after_byte) => {
                                let clamped =
                                    crate::ui::editor::clamp_char_boundary(content, after_byte);
                                let line_end = content[clamped..]
                                    .find('\n')
                                    .map_or(content.len(), |rel| clamped + rel);
                                let mut next =
                                    String::with_capacity(content.len() + extracted.len() + 2);
                                next.push_str(&content[..line_end]);
                                next.push('\n');
                                next.push_str(&extracted);
                                let cur = next.len();
                                next.push_str(&content[line_end..]);
                                (next, cur)
                            }
                            None => {
                                let mut next = content.to_owned();
                                if !next.is_empty() && !next.ends_with('\n') {
                                    next.push('\n');
                                }
                                next.push_str(&extracted);
                                let cur = next.len();
                                (next, cur)
                            }
                        }
                    };

                    if let Some(pane_is_sec) = self.pane_for_note(&target_note_id, is_secondary) {
                        let content = self.pane_note_content(pane_is_sec).to_owned();
                        let (next, cur) = format_ocr_edit(&content);
                        self.apply_pane_content_edit(pane_is_sec, next, cur);
                    } else if let Some(content) =
                        self.note_content_by_id(&target_note_id).map(str::to_owned)
                    {
                        let (next, _) = format_ocr_edit(&content);
                        self.persist_note_by_id(&target_note_id, &next);
                    }
                    self.show_toast(format!("Inserted OCR text{source_label}"), now_secs);
                }
                Ok(_) => self.show_toast(
                    if source_label.is_empty() {
                        "OCR found no text in image"
                    } else {
                        "OCR found no text in clipboard image"
                    },
                    now_secs,
                ),
                Err(err) => self.show_toast(err, now_secs),
            },
            BackgroundWorkResult::ImagesImported {
                target_note_id,
                is_secondary,
                cursor_byte,
                selection,
                imported,
                errors,
            } => {
                self.pending_image_imports = self.pending_image_imports.saturating_sub(1);
                if imported.is_empty() {
                    if let Some(err) = errors.last() {
                        self.show_toast(err.clone(), now_secs);
                    }
                    return;
                }
                let mut snippets = Vec::with_capacity(imported.len());
                for (alt, rel_path) in &imported {
                    snippets.push(format_image_markdown(alt, rel_path));
                    if let Some(resolved) =
                        crate::storage::resolve_image_path(&self.data_dir, rel_path)
                    {
                        let _ = self.images.get_or_load(&resolved, 1.0);
                    }
                }
                let joined = snippets.join("\n");
                if let Some(pane_is_sec) = self.pane_for_note(&target_note_id, is_secondary) {
                    let content = self.pane_note_content(pane_is_sec).to_owned();
                    let (next, next_cursor) =
                        insert_image_markdown(&content, cursor_byte, selection, &joined);
                    self.apply_pane_content_edit(pane_is_sec, next, next_cursor);
                } else if let Some(content) =
                    self.note_content_by_id(&target_note_id).map(str::to_owned)
                {
                    let (next, _) =
                        insert_image_markdown(&content, cursor_byte, selection, &joined);
                    self.persist_note_by_id(&target_note_id, &next);
                }
                let count = imported.len();
                self.show_toast(
                    if count == 1 {
                        "Added image".to_owned()
                    } else {
                        format!("Added {count} images")
                    },
                    now_secs,
                );
            }
        }
    }

    pub fn drain_background_jobs(&mut self, now_secs: f64) -> bool {
        let mut results = Vec::new();
        while let Ok(res) = self.bg_rx.try_recv() {
            results.push(res);
        }
        if results.is_empty() {
            return false;
        }
        for res in results {
            self.apply_background_result(res, now_secs);
        }
        true
    }

    pub fn drain_background_jobs_blocking(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let now_secs = self.last_clock_secs;
        self.drain_background_jobs(now_secs);
        while self.pending_bg_jobs > 0 {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            match self.bg_rx.recv_timeout(remaining) {
                Ok(res) => {
                    self.apply_background_result(res, now_secs);
                    self.drain_background_jobs(now_secs);
                }
                Err(_) => break,
            }
        }
    }

    pub fn open_image_lightbox(&mut self, lb: LightboxImage) {
        self.export_menu_open = false;
        self.lightbox_zoom = LightboxZoom::Fit;
        self.lightbox_image = Some(lb);
    }

    pub fn close_image_lightbox(&mut self, tx: &mut Tx) {
        self.lightbox_image = None;
        self.lightbox_zoom = LightboxZoom::Fit;
        self.focus_active_editor(tx);
    }

    pub fn active_note_image_count(&self) -> usize {
        let is_sec = self.settings.split_screen && self.active_pane_is_secondary;
        let pane = if is_sec {
            &self.secondary_pane
        } else {
            &self.primary_pane
        };
        let note_id = self.pane_note_id(is_sec);
        let content = self.pane_note_content(is_sec);
        if let Some(cached) = &pane.cached_parse {
            if cached.note_id == note_id && cached.text_len == content.len() {
                return cached.doc.images.len();
            }
        }
        if !content.contains("![") {
            return 0;
        }
        crate::engine::markdown::parse_document(content, false, false)
            .images
            .len()
    }

    fn pane_lightbox_entries(&self, is_secondary: bool) -> Vec<LightboxImage> {
        let content = self.pane_note_content(is_secondary);
        if !content.contains("![") {
            return Vec::new();
        }
        let pane = if is_secondary {
            &self.secondary_pane
        } else {
            &self.primary_pane
        };
        let note_id = self.pane_note_id(is_secondary);
        let fallback_doc;
        let images = if let Some(cached) = pane
            .cached_parse
            .as_ref()
            .filter(|c| c.note_id == note_id && c.text_len == content.len())
        {
            &cached.doc.images
        } else {
            fallback_doc = crate::engine::markdown::parse_document(content, false, false);
            &fallback_doc.images
        };

        let mut out = Vec::with_capacity(images.len());
        for img in images {
            if let Some(path) = crate::storage::resolve_image_path(&self.data_dir, &img.url) {
                let alt = if img.alt.trim().is_empty() {
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("image")
                        .to_owned()
                } else {
                    img.alt.trim().to_owned()
                };
                out.push(LightboxImage {
                    path,
                    alt,
                    is_secondary,
                    markdown_range: img.full_range.clone(),
                });
            }
        }
        out
    }

    pub fn lightbox_position(&self) -> Option<(usize, usize)> {
        let lb = self.lightbox_image.as_ref()?;
        let entries = self.pane_lightbox_entries(lb.is_secondary);
        if entries.is_empty() {
            return None;
        }
        let idx = entries
            .iter()
            .position(|e| e.markdown_range == lb.markdown_range)
            .or_else(|| entries.iter().position(|e| e.path == lb.path))
            .unwrap_or(0);
        Some((idx, entries.len()))
    }

    pub fn step_lightbox_image(&mut self, delta: isize) {
        let Some(lb) = self.lightbox_image.as_ref() else {
            return;
        };
        let entries = self.pane_lightbox_entries(lb.is_secondary);
        if entries.len() <= 1 {
            return;
        }
        let current = entries
            .iter()
            .position(|e| e.markdown_range == lb.markdown_range)
            .or_else(|| entries.iter().position(|e| e.path == lb.path))
            .unwrap_or(0);
        let len = entries.len() as isize;
        let next = ((current as isize + delta).rem_euclid(len)) as usize;
        self.lightbox_image = Some(entries[next].clone());
        self.lightbox_zoom = LightboxZoom::Fit;
    }

    pub fn lightbox_zoom_in(&mut self, current_effective: f32) {
        let next = LIGHTBOX_ZOOM_STEPS
            .iter()
            .copied()
            .find(|&s| s > current_effective + 0.02)
            .unwrap_or(*LIGHTBOX_ZOOM_STEPS.last().unwrap_or(&3.0));
        self.lightbox_zoom = LightboxZoom::Scale(next);
    }

    pub fn lightbox_zoom_out(&mut self, current_effective: f32) {
        let prev = LIGHTBOX_ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&s| s < current_effective - 0.02)
            .unwrap_or(LIGHTBOX_ZOOM_STEPS[0]);
        self.lightbox_zoom = LightboxZoom::Scale(prev);
    }

    pub fn lightbox_toggle_fit_or_actual(&mut self) {
        self.lightbox_zoom = match self.lightbox_zoom {
            LightboxZoom::Fit => LightboxZoom::Scale(1.0),
            LightboxZoom::Scale(_) => LightboxZoom::Fit,
        };
    }

    pub fn insert_image_bytes_in_pane(
        &mut self,
        is_secondary: bool,
        bytes: &[u8],
        extension: &str,
        alt: &str,
        now_secs: f64,
    ) -> bool {
        let cleaned_ext = extension.trim().trim_start_matches('.').to_ascii_lowercase();
        if !is_supported_image_extension(&cleaned_ext) {
            self.show_toast(
                format!("Couldn't add image: Unsupported image format: '{extension}'"),
                now_secs,
            );
            return false;
        }
        if bytes.is_empty() {
            self.show_toast("Couldn't add image: Image data is empty", now_secs);
            return false;
        }
        if bytes.len() > MAX_IMAGE_BYTES {
            self.show_toast(
                format!(
                    "Couldn't add image: Image exceeds 32 MB limit ({} bytes)",
                    bytes.len()
                ),
                now_secs,
            );
            return false;
        }

        let (target_note_id, cursor_byte, selection) = self.capture_pane_cursor(is_secondary);
        let data_dir = self.data_dir.clone();
        let bytes_owned = bytes.to_vec();
        let alt_owned = alt.to_owned();
        let bg_tx = self.bg_tx.clone();
        let wake = self.ui_wake_handle();
        self.pending_bg_jobs += 1;
        self.pending_image_imports += 1;

        std::thread::spawn(move || {
            let (imported, errors) = match save_image_bytes(&data_dir, &bytes_owned, &cleaned_ext) {
                Ok(rel_path) => (vec![(alt_owned, rel_path)], Vec::new()),
                Err(err) => (Vec::new(), vec![format!("Couldn't add image: {err}")]),
            };
            let _ = bg_tx.send(BackgroundWorkResult::ImagesImported {
                target_note_id,
                is_secondary,
                cursor_byte,
                selection,
                imported,
                errors,
            });
            wake.wake();
        });
        true
    }

    pub fn insert_image_files_in_pane(
        &mut self,
        is_secondary: bool,
        paths: &[PathBuf],
        _now_secs: f64,
    ) -> usize {
        let supported: Vec<PathBuf> = paths
            .iter()
            .filter(|p| is_supported_image_file(p))
            .cloned()
            .collect();
        if supported.is_empty() {
            return 0;
        }

        let count = supported.len();
        let (target_note_id, cursor_byte, selection) = self.capture_pane_cursor(is_secondary);
        let data_dir = self.data_dir.clone();
        let bg_tx = self.bg_tx.clone();
        let wake = self.ui_wake_handle();
        self.pending_bg_jobs += 1;
        self.pending_image_imports += 1;

        std::thread::spawn(move || {
            let mut imported = Vec::with_capacity(supported.len());
            let mut errors = Vec::new();
            for path in &supported {
                match import_image_file(&data_dir, path) {
                    Ok((alt, rel_path)) => imported.push((alt, rel_path)),
                    Err(err) => errors.push(format!("Couldn't add image: {err}")),
                }
            }
            let _ = bg_tx.send(BackgroundWorkResult::ImagesImported {
                target_note_id,
                is_secondary,
                cursor_byte,
                selection,
                imported,
                errors,
            });
            wake.wake();
        });
        count
    }

    pub fn paste_image_from_clipboard(&mut self, _now_secs: f64) {
        let is_secondary = self.settings.split_screen && self.active_pane_is_secondary;
        let (target_note_id, cursor_byte, selection) = self.capture_pane_cursor(is_secondary);
        let data_dir = self.data_dir.clone();
        let bg_tx = self.bg_tx.clone();
        let wake = self.ui_wake_handle();
        self.pending_bg_jobs += 1;
        self.pending_image_imports += 1;

        std::thread::spawn(move || {
            let (imported, errors) = match arboard::Clipboard::new() {
                Err(_) => (Vec::new(), vec!["Clipboard unavailable".to_owned()]),
                Ok(mut cb) => match cb.get_image() {
                    Err(_) => (Vec::new(), vec!["No image found in clipboard".to_owned()]),
                    Ok(img) => {
                        let png = encode_rgba_to_png(img.width as u32, img.height as u32, &img.bytes);
                        match save_image_bytes(&data_dir, &png, "png") {
                            Ok(rel_path) => (vec![("screenshot".to_owned(), rel_path)], Vec::new()),
                            Err(err) => (Vec::new(), vec![format!("Couldn't add image: {err}")]),
                        }
                    }
                },
            };
            let _ = bg_tx.send(BackgroundWorkResult::ImagesImported {
                target_note_id,
                is_secondary,
                cursor_byte,
                selection,
                imported,
                errors,
            });
            wake.wake();
        });
    }

    pub fn pick_images_to_insert(&mut self, tx: &mut Tx) {
        let is_sec = self.settings.split_screen && self.active_pane_is_secondary;
        let opts = FileDialogOptions::new()
            .filter("Images", SUPPORTED_IMAGE_EXTENSIONS)
            .confirm_label("Insert");
        tx.open_files(opts, move |s: &mut RustNotesApp, res, tx| match res {
            Ok(Some(paths)) if !paths.is_empty() => {
                s.insert_image_files_in_pane(is_sec, &paths, tx.t());
                s.focus_active_editor(tx);
            }
            Ok(_) => {}
            Err(err) => {
                s.show_toast(format!("Couldn't open image picker: {err}"), tx.t());
            }
        });
    }

    pub fn ocr_image_at_path(
        &mut self,
        path: &Path,
        is_secondary: bool,
        insert_after_byte: usize,
        now_secs: f64,
    ) {
        let target_note_id = self.pane_note_id(is_secondary);
        let path_owned = path.to_path_buf();
        let bg_tx = self.bg_tx.clone();
        let wake = self.ui_wake_handle();
        self.pending_bg_jobs += 1;
        self.show_toast("Running OCR…", now_secs);
        self.wake_ui();

        std::thread::spawn(move || {
            let result = ocr_image_file(&path_owned).map_err(|err| format!("OCR error: {err}"));
            let _ = bg_tx.send(BackgroundWorkResult::Ocr {
                target_note_id,
                is_secondary,
                insert_after_byte: Some(insert_after_byte),
                source_label: "",
                result,
            });
            wake.wake();
        });
    }

    pub fn remove_image_in_pane(
        &mut self,
        is_secondary: bool,
        range: Range<usize>,
        now_secs: f64,
    ) {
        let content = self.pane_note_content(is_secondary).to_owned();
        let (next, next_cursor) = remove_image_markdown(&content, range);
        if next != content {
            self.apply_pane_content_edit(is_secondary, next, next_cursor);
            self.lightbox_image = None;
            self.show_toast("Removed image", now_secs);
        }
    }

    pub fn relink_image_in_pane(
        &mut self,
        is_secondary: bool,
        range: Range<usize>,
        alt: &str,
        chosen_path: &Path,
        now_secs: f64,
    ) -> bool {
        let content = self.pane_note_content(is_secondary).to_owned();
        if range.start > range.end
            || range.end > content.len()
            || !content.is_char_boundary(range.start)
            || !content.is_char_boundary(range.end)
        {
            self.show_toast("Could not locate image link to update", now_secs);
            return false;
        }
        match import_image_file(&self.data_dir, chosen_path) {
            Ok((default_alt, rel_path)) => {
                let final_alt = if alt.trim().is_empty() {
                    default_alt.as_str()
                } else {
                    alt.trim()
                };
                let replacement = format_image_markdown(final_alt, &rel_path);
                let mut next = String::with_capacity(
                    content.len() - (range.end - range.start) + replacement.len(),
                );
                next.push_str(&content[..range.start]);
                next.push_str(&replacement);
                next.push_str(&content[range.end..]);
                let next_cursor = range.start + replacement.len();
                let new_range = range.start..next_cursor;
                self.apply_pane_content_edit(is_secondary, next, next_cursor);
                let resolved = self.data_dir.join(&rel_path);
                self.images.invalidate(&resolved);
                let _ = self.images.get_or_load(&resolved, 1.0);
                if let Some(lb) = &mut self.lightbox_image {
                    if lb.is_secondary == is_secondary && lb.markdown_range == range {
                        lb.path = resolved;
                        lb.alt = final_alt.to_owned();
                        lb.markdown_range = new_range;
                        self.lightbox_zoom = LightboxZoom::Fit;
                    }
                }
                self.show_toast("Relocated image", now_secs);
                true
            }
            Err(err) => {
                self.show_toast(format!("Couldn't relocate image: {err}"), now_secs);
                false
            }
        }
    }

    pub fn open_relocate_image_picker(
        &mut self,
        is_secondary: bool,
        range: Range<usize>,
        alt: String,
        tx: &mut Tx,
    ) {
        let opts = FileDialogOptions::new()
            .filter("Images", SUPPORTED_IMAGE_EXTENSIONS)
            .confirm_label("Relocate");
        tx.open_file(opts, move |s: &mut RustNotesApp, res, tx| match res {
            Ok(Some(path)) => {
                s.relink_image_in_pane(is_secondary, range.clone(), &alt, &path, tx.t());
                s.focus_active_editor(tx);
            }
            Ok(None) => {}
            Err(err) => {
                s.show_toast(format!("Couldn't open image picker: {err}"), tx.t());
            }
        });
    }

    pub fn run_ocr_from_clipboard(&mut self, now_secs: f64) {
        let is_secondary = self.settings.split_screen && self.active_pane_is_secondary;
        let target_note_id = self.pane_note_id(is_secondary);
        let bg_tx = self.bg_tx.clone();
        let wake = self.ui_wake_handle();
        self.pending_bg_jobs += 1;
        self.show_toast("Running OCR…", now_secs);
        self.wake_ui();

        std::thread::spawn(move || {
            let result = match arboard::Clipboard::new() {
                Err(_) => Err("Clipboard unavailable".to_owned()),
                Ok(mut cb) => match cb.get_image() {
                    Err(_) => Err("No image found in clipboard".to_owned()),
                    Ok(img) => {
                        let png = encode_rgba_to_png(img.width as u32, img.height as u32, &img.bytes);
                        ocr_image_bytes(&png, "png").map_err(|e| format!("OCR error: {e}"))
                    }
                },
            };
            let _ = bg_tx.send(BackgroundWorkResult::Ocr {
                target_note_id,
                is_secondary,
                insert_after_byte: None,
                source_label: " from clipboard",
                result,
            });
            wake.wake();
        });
    }

    pub fn handle_dropped_files(&mut self, paths: &[PathBuf], now_secs: f64) {
        let image_paths: Vec<PathBuf> = paths
            .iter()
            .filter(|p| is_supported_image_file(p))
            .cloned()
            .collect();
        if image_paths.is_empty() {
            if !paths.is_empty() {
                self.show_toast(
                    "Drop a PNG, JPG, GIF, WebP, BMP, or SVG image",
                    now_secs,
                );
            }
            return;
        }
        let is_sec = self.settings.split_screen && self.active_pane_is_secondary;
        self.insert_image_files_in_pane(is_sec, &image_paths, now_secs);
    }

    fn drain_ipc(&mut self, now_secs: f64) -> bool {
        let mut pending = Vec::new();
        if let Some(rx) = &self.ipc_rx {
            while let Ok(req) = rx.try_recv() {
                pending.push(req);
            }
        }
        if pending.is_empty() {
            return false;
        }
        for req in pending {
            if req.claimed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                continue;
            }
            let reply_str = match self.apply_url_action(&req.action) {
                Ok((_, json)) => json,
                Err(err) => {
                    self.show_toast(format!("URL error: {err}"), now_secs);
                    format!(
                        r#"{{"error":{}}}"#,
                        serde_json::to_string(&err).unwrap_or_default()
                    )
                }
            };
            if let Some(reply_tx) = req.reply {
                let _ = reply_tx.send(reply_str);
            }
        }
        true
    }

    fn selected_text_in_active_pane(&self) -> Option<String> {
        let is_sec = self.settings.split_screen && self.active_pane_is_secondary;
        let pane = if is_sec {
            &self.secondary_pane
        } else {
            &self.primary_pane
        };
        let (a, b) = pane.last_selection?;
        pane.edit.text.get(a..b).map(str::to_owned)
    }

    pub fn active_theme(&self, system_dark: bool) -> ThemePalette {
        self.themes
            .resolve_for_space(&self.settings, self.viewing_slotted, system_dark)
            .clone()
    }

    pub fn toggle_pin(&mut self, now_secs: f64) {
        self.settings.pinned = !self.settings.pinned;
        self.save_settings();
        if let Some(wh) = &self.window_handle {
            wh.set_always_on_top(self.settings.pinned);
        }
        self.show_toast(
            if self.settings.pinned {
                "Window pinned on top"
            } else {
                "Window unpinned"
            },
            now_secs,
        );
    }
}

impl Drop for RustNotesApp {
    fn drop(&mut self) {
        let now_secs = self.last_clock_secs;
        self.drain_background_jobs(now_secs);
        if self.pending_image_imports > 0 {
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.pending_image_imports > 0 {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                match self.bg_rx.recv_timeout(deadline.saturating_duration_since(now)) {
                    Ok(res) => {
                        self.apply_background_result(res, now_secs);
                        self.drain_background_jobs(now_secs);
                    }
                    Err(_) => break,
                }
            }
        }
        self.flush_dirty_notes();
    }
}

/// Rune frame poll: drives IPC drain, timer ticks, AutoPaste, toast expiry, backups, and focus requests.
pub fn poll(s: &mut RustNotesApp, now: f64, tx: &mut Tx) -> bool {
    s.last_clock_secs = now;
    let mut dirty = false;

    if !s.dirty_notes.is_empty() {
        let now_inst = Instant::now();
        if let Some(oldest) = s.dirty_notes.values().copied().min() {
            let elapsed = now_inst.saturating_duration_since(oldest);
            if elapsed >= DIRTY_NOTE_DEBOUNCE {
                s.flush_dirty_notes();
            } else {
                let remaining = DIRTY_NOTE_DEBOUNCE
                    .saturating_sub(elapsed)
                    .max(Duration::from_millis(50));
                if s.dirty_wake_at.is_none_or(|at| now >= at) {
                    s.dirty_wake_at = Some(now + remaining.as_secs_f64());
                    tx.wake_after(remaining);
                }
            }
        }
    }

    if s.sync_runtime_fonts(tx) {
        dirty = true;
    }

    if let Some(ms) = s.exit_after_ms {
        let elapsed_ms = s.started_at.elapsed().as_millis() as u64;
        if elapsed_ms >= ms {
            tx.quit();
            return false;
        }
        tx.wake_after(Duration::from_millis((ms - elapsed_ms).min(100)));
    }

    if s.primary_pane.request_focus {
        s.primary_pane.request_focus = false;
        tx.focus(PRIMARY_EDITOR_KEY, false);
        dirty = true;
    } else if s.secondary_pane.request_focus {
        s.secondary_pane.request_focus = false;
        tx.focus(SECONDARY_EDITOR_KEY, false);
        dirty = true;
    }

    if s.drain_ipc(now) {
        dirty = true;
    }

    if s.drain_background_jobs(now) {
        dirty = true;
    }
    if s.pending_bg_jobs > 0 {
        tx.wake_after(Duration::from_millis(20));
    }

    let (images_ready, images_pending) = s.images.poll_pending();
    if images_ready {
        dirty = true;
    }
    if images_pending {
        tx.wake_after(Duration::from_millis(50));
    }

    if s.auto_update_check
        && !s.auto_update_triggered
        && s.settings.privacy_allow_update_checks
    {
        s.auto_update_triggered = true;
        s.start_update_check(false);
        dirty = true;
    }

    if s.drain_update_events(now, tx) {
        dirty = true;
    }

    if matches!(
        s.update_state,
        UpdateState::Checking | UpdateState::Installing(_)
    ) {
        tx.wake_after(Duration::from_millis(150));
    }

    if s.drain_sync_events(now) {
        dirty = true;
    }

    if s.sync_in_flight {
        tx.wake_after(Duration::from_millis(150));
    } else if s.auto_update_check
        && s.settings.privacy_allow_sync
        && SyncConfig::from_settings(&s.settings).is_ok()
    {
        if !s.auto_sync_startup_done {
            s.auto_sync_startup_done = true;
            s.start_sync(false);
            dirty = true;
        } else if s.sync_followup_needed {
            let ready_at = s.sync_followup_at_secs.unwrap_or(now);
            if now >= ready_at {
                s.start_sync(false);
                dirty = true;
            } else {
                tx.wake_after(Duration::from_secs_f64((ready_at - now).max(0.05)));
            }
        } else if let Some(mutated_at) = s.last_local_mutation_secs {
            let elapsed = now - mutated_at;
            if elapsed >= 3.0 {
                s.start_sync(false);
                dirty = true;
            } else {
                tx.wake_after(Duration::from_secs_f64((3.0 - elapsed).max(0.1)));
            }
        } else if s.settings.sync_interval_secs > 0 {
            let interval = s.settings.sync_interval_secs as f64;
            let elapsed = now - s.last_sync_poll_secs;
            if elapsed >= interval {
                s.start_sync(false);
                dirty = true;
            } else {
                tx.wake_after(Duration::from_secs_f64((interval - elapsed).clamp(0.5, 15.0)));
            }
        }
    }

    // Active timer ticking
    if s.timer.status() == TimerStatus::Running {
        let prev = s.timer_ui.last_tick_secs.unwrap_or(now);
        let dt = (now - prev).clamp(0.0, 2.0);
        s.timer_ui.last_tick_secs = Some(now);
        if dt > 0.0 {
            if let Some(alert) = s.timer.tick(dt) {
                fire_timer_alert(&alert, &s.settings, &mut s.timer_ui);
            }
            dirty = true;
        }
        tx.wake_after(Duration::from_millis(200));
    } else {
        s.timer_ui.last_tick_secs = None;
    }

    // AutoPaste clipboard watcher
    if s.autopaste.active {
        if now - s.last_autopaste_poll_secs >= 0.45 {
            s.last_autopaste_poll_secs = now;
            if let Ok(mut cb) = arboard::Clipboard::new() {
                if let Ok(clip) = cb.get_text() {
                    let is_code =
                        parse_header(&s.current_focused_note().content, &s.settings).kind
                            == Some(KeywordKind::Code);
                    if let Some(to_append) =
                        s.autopaste.on_clipboard_text(&clip, is_code, &s.settings)
                    {
                        let delim = s.autopaste.delimiter.clone();
                        s.insert_text_into_active_note(&to_append, &delim);
                        dirty = true;
                    }
                }
            }
        }
        tx.wake_after(Duration::from_millis(450));
    }

    // Toast expiry
    if let Some((_, shown_at)) = &s.toast {
        let elapsed = now - *shown_at;
        if elapsed >= 2.6 {
            s.toast = None;
            dirty = true;
        } else {
            tx.wake_after(Duration::from_secs_f64((2.6 - elapsed).max(0.05)));
        }
    }

    // Periodic auto-backup check (every 60s)
    if now - s.last_backup_check_secs >= 60.0 {
        s.last_backup_check_secs = now;
        if should_auto_backup(s.last_backup_at, s.settings.backup_interval, Utc::now()) {
            s.flush_dirty_notes();
            let db_path = s.data_dir.join("notes.db");
            let backups_dir = s.data_dir.join("backups");
            if create_backup(&db_path, &backups_dir, s.settings.backups_to_keep).is_ok() {
                s.settings_ui.backups = list_backups(&backups_dir).unwrap_or_default();
                s.last_backup_at = s.settings_ui.backups.first().map(|b| b.modified);
            }
        }
    }

    dirty
}

/// Window-wide capture-phase keyboard shortcuts (`App::on_key_capture`).
pub fn on_modifiers(s: &mut RustNotesApp, mods: Mods, _tx: &mut Tx) {
    s.cmd_held = mods.cmd;
}

pub fn on_key_capture(s: &mut RustNotesApp, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let now_secs = tx.t();

    // Escape dismisses topmost modal/overlay
    if ev.key == Key::Escape && ev.mods.is_empty() {
        if s.lightbox_image.is_some() {
            s.close_image_lightbox(tx);
            return true;
        }
        if s.settings_ui.open {
            s.settings_ui.open = false;
            s.focus_active_editor(tx);
            return true;
        }
        if s.void_modal.open {
            s.void_modal.open = false;
            s.void_modal.confirm_empty = false;
            s.focus_active_editor(tx);
            return true;
        }
        if s.confirm_delete_id.is_some() {
            s.cancel_pending_delete(tx);
            return true;
        }
        if s.export_menu_open {
            s.export_menu_open = false;
            s.focus_active_editor(tx);
            return true;
        }
        if s.image_nav_open {
            s.image_nav_open = false;
            s.focus_active_editor(tx);
            return true;
        }
        if s.timer_ui.fullscreen {
            s.timer.stop();
            s.timer_ui.fullscreen = false;
            s.timer_ui.alert_banner = None;
            return true;
        }
        if s.search_pane.open {
            return handle_search_pane_key(s, ev, tx);
        }
        if s.find_bar.open {
            s.find_bar.close();
            s.focus_active_editor(tx);
            return true;
        }
        return false;
    }

    // While a lightbox is open, support Left/Right navigation & zoom keys, and block global note shortcuts
    if s.lightbox_image.is_some() {
        match &ev.key {
            Key::Left if ev.mods.is_empty() => {
                s.step_lightbox_image(-1);
                return true;
            }
            Key::Right if ev.mods.is_empty() => {
                s.step_lightbox_image(1);
                return true;
            }
            Key::Text(t) if ev.mods.is_empty() && (t == "+" || t == "=") => {
                let cur = match s.lightbox_zoom {
                    LightboxZoom::Fit => 1.0,
                    LightboxZoom::Scale(z) => z,
                };
                s.lightbox_zoom_in(cur);
                return true;
            }
            Key::Text(t) if ev.mods.is_empty() && t == "-" => {
                let cur = match s.lightbox_zoom {
                    LightboxZoom::Fit => 1.0,
                    LightboxZoom::Scale(z) => z,
                };
                s.lightbox_zoom_out(cur);
                return true;
            }
            Key::Text(t) if ev.mods.is_empty() && t == "0" => {
                s.lightbox_toggle_fit_or_actual();
                return true;
            }
            Key::Text(t) if ev.mods.is_empty() && t == "1" => {
                s.lightbox_zoom = LightboxZoom::Scale(1.0);
                return true;
            }
            _ => return false,
        }
    }
    if s.timer_ui.fullscreen {
        return false;
    }
    if s.settings_ui.open {
        if ev.is_command(',') && !ev.mods.shift && !ev.mods.alt {
            s.settings_ui.open = false;
            s.focus_active_editor(tx);
            return true;
        }
        return false;
    }
    if s.void_modal.open {
        if !s.void_notes_cache.is_empty() {
            let max_idx = s.void_notes_cache.len() - 1;
            s.void_modal.selected_idx = s.void_modal.selected_idx.min(max_idx);
            match ev.key {
                Key::Down if ev.mods.is_empty() => {
                    s.void_modal.selected_idx = (s.void_modal.selected_idx + 1).min(max_idx);
                    return true;
                }
                Key::Up if ev.mods.is_empty() => {
                    s.void_modal.selected_idx = s.void_modal.selected_idx.saturating_sub(1);
                    return true;
                }
                Key::Enter if ev.mods.is_empty() => {
                    let id = s.void_notes_cache[s.void_modal.selected_idx].id.clone();
                    s.restore_from_void(&id, now_secs);
                    s.void_modal.selected_idx = s
                        .void_modal
                        .selected_idx
                        .min(s.void_notes_cache.len().saturating_sub(1));
                    if s.void_notes_cache.is_empty() {
                        s.void_modal.open = false;
                    }
                    if !s.void_modal.open {
                        s.void_modal.confirm_empty = false;
                        s.focus_active_editor(tx);
                    }
                    return true;
                }
                _ => {}
            }
        }
        return false;
    }
    if s.confirm_delete_id.is_some() {
        if ev.key == Key::Enter && ev.mods.is_empty() {
            s.confirm_pending_delete(now_secs, tx);
        }
        return true;
    }
    if s.search_pane.open {
        if ev.is_command('f') && !ev.mods.alt {
            s.search_pane.close();
            if ev.mods.shift {
                s.export_menu_open = false;
                let sel = s.selected_text_in_active_pane();
                s.find_bar.open_bar(sel);
                s.recompute_find_matches();
                tx.focus(FIND_INPUT_KEY, false);
            } else {
                s.focus_active_editor(tx);
            }
            return true;
        }
        return handle_search_pane_key(s, ev, tx);
    }

    if ev.mods.alt {
        return false;
    }

    // Cmd/Ctrl+G / Cmd/Ctrl+Shift+G step Find matches while Find bar is open
    if s.find_bar.open && ev.is_command('g') {
        if ev.mods.shift {
            s.find_step_prev();
        } else {
            s.find_step_next();
        }
        return true;
    }

    // Cmd/Ctrl+Shift+I insert image from file
    if ev.is_command('i') && ev.mods.shift {
        s.export_menu_open = false;
        s.pick_images_to_insert(tx);
        return true;
    }

    // Cmd/Ctrl+N create new ephemeral note
    if ev.is_command('n') && !ev.mods.shift {
        s.create_new_note_or_warn(now_secs);
        s.focus_active_editor(tx);
        return true;
    }

    // Cmd/Ctrl+[ previous (newer or create at front)
    if ev.is_command('[') {
        s.step_newer_or_create();
        s.slot_bar.touch(now_secs);
        s.focus_active_editor(tx);
        return true;
    }

    // Cmd/Ctrl+] next (older, OR start a new note when at the end and current page has text)
    if ev.is_command(']') {
        s.step_older_or_create();
        s.slot_bar.touch(now_secs);
        s.focus_active_editor(tx);
        return true;
    }

    // Cmd/Ctrl+Shift+1 promote current ephemeral note to front
    if ev.is_command('1') && ev.mods.shift {
        if s.promote_current_ephemeral() {
            s.show_toast("Promoted note to front", now_secs);
        }
        return true;
    }

    // Cmd/Ctrl+1..9 jump to front or slotted note
    if !ev.mods.shift {
        for digit in '1'..='9' {
            if ev.is_command(digit) {
                let idx = (digit as u8 - b'1') as usize;
                if idx == 0
                    && !s.viewing_slotted
                    && !s.settings.split_screen
                    && (!s.settings.enable_slot_number_shortcuts || s.ephemeral_idx > 0)
                {
                    s.jump_to_front();
                } else if s.viewing_slotted
                    || s.settings.split_screen
                    || s.settings.enable_slot_number_shortcuts
                {
                    if let Some(slot) = SlotIndex::new(idx as u8) {
                        s.select_slot(slot, tx);
                    }
                }
                return true;
            }
        }
    }

    // Cmd+Shift+T toggle split screen / Cmd+T swap space
    if ev.is_command('t') {
        if ev.mods.shift {
            s.toggle_split_screen();
        } else {
            s.swap_space();
        }
        s.slot_bar.touch(now_secs);
        s.focus_active_editor(tx);
        return true;
    }

    // Cmd+Shift+F Find & Replace / Cmd+F Search pane
    if ev.is_command('f') {
        s.export_menu_open = false;
        if ev.mods.shift {
            s.search_pane.close();
            let sel = s.selected_text_in_active_pane();
            s.find_bar.open_bar(sel);
            s.recompute_find_matches();
            tx.focus(FIND_INPUT_KEY, false);
        } else {
            s.find_bar.close();
            s.search_pane.open_pane(s.viewing_slotted);
            tx.focus(SEARCH_INPUT_KEY, false);
        }
        return true;
    }

    if ev.is_command('d') && !ev.mods.shift {
        s.request_delete_current_note(now_secs, tx);
        return true;
    }

    // Cmd+P toggle always-on-top pin
    if ev.is_command('p') && !ev.mods.shift {
        s.toggle_pin(now_secs);
        return true;
    }

    // Cmd++ / Cmd+= / Cmd+- / Cmd+0 adjust or reset font size
    if ev.is_command('+') || ev.is_command('=') {
        s.settings.increase_text_size();
        s.save_settings();
        return true;
    }
    if ev.is_command('-') {
        s.settings.decrease_text_size();
        s.save_settings();
        return true;
    }
    if ev.is_command('0') && !ev.mods.shift {
        s.settings.text_size = TextSize::default();
        s.save_settings();
        s.show_toast("Text size reset", now_secs);
        return true;
    }

    // Cmd+S quick export
    if ev.is_command('s') && !ev.mods.shift {
        let dest = s
            .settings
            .quick_export_destination
            .unwrap_or(ExportDestination::Markdown);
        s.export_current_note(dest, now_secs);
        return true;
    }

    // Cmd+, Settings
    if ev.is_command(',') && !ev.mods.shift {
        s.open_settings();
        return true;
    }

    // Cmd+W close window
    if ev.is_command('w') && !ev.mods.shift {
        tx.close_window();
        return true;
    }

    false
}

/// Root Rune view function.
pub fn view(s: &RustNotesApp, cx: &mut Cx<RustNotesApp>) -> El {
    let system_dark = cx.system_dark();
    let (win_w, win_h) = cx.window_size();
    let scale = cx.env().scale;
    let has_modal_open = s.confirm_delete_id.is_some()
        || s.search_pane.open
        || s.void_modal.open
        || s.settings_ui.open
        || s.lightbox_image.is_some();
    let is_fullscreen_timer = s.timer_ui.fullscreen && s.timer.status() != TimerStatus::Idle;
    let show_titlebar_controls =
        is_fullscreen_timer || has_modal_open || s.top_chrome_visible();

    let chrome_insets = cx.chrome_insets();
    let raw_leading = chrome_insets.leading.max(cx.titlebar_inset());
    if raw_leading > 0.0 {
        s.cached_titlebar_leading.set(raw_leading);
    }
    let prev_controls_visible = s.prev_titlebar_controls_visible.replace(show_titlebar_controls);
    let effective_leading = if raw_leading > 0.0 {
        raw_leading
    } else if !show_titlebar_controls || !prev_controls_visible {
        s.cached_titlebar_leading.get()
    } else {
        0.0
    };
    let titlebar_leading = if cfg!(target_os = "macos") || effective_leading > 70.0 {
        effective_leading
    } else {
        0.0
    };
    cx.set_titlebar(rune::Titlebar::new(36.0).controls(show_titlebar_controls));

    let active_theme = s.active_theme(system_dark);

    // Fullscreen timer mode takes over the canvas
    if is_fullscreen_timer {
        return view_fullscreen_timer(&s.timer, &active_theme, &s.timer_ui);
    }

    let bg_alpha = if s.settings.translucent_mode {
        (s.settings.translucency_opacity.clamp(0.25, 1.0) * 255.0) as u8
    } else {
        255
    };
    let root_bg = hex_to_color_alpha(&active_theme.background, bg_alpha);
    let hairline = if active_theme.is_dark_theme {
        Color::srgba_u8(255, 255, 255, 26)
    } else {
        hex_to_color(&active_theme.type_hyper_light)
    };
    let active_find = s.find_bar.active_match();

    let top_chrome_h = chrome_insets.height.max(36.0) + chrome_insets.top;
    let slot_bar_el = if !has_modal_open
        && (s.viewing_slotted || s.settings.split_screen)
        && !s.find_bar.open
    {
        view_slot_bar(
            s.active_slot,
            &s.slotted,
            &s.settings,
            &active_theme,
            &s.slot_bar,
            s.last_clock_secs,
            s.slot_bar_hidden_while_editing(),
        )
    } else {
        None
    };
    let slot_bar_h = if slot_bar_el.is_some() { 34.0 } else { 0.0 };
    let bottom_chrome_h = if s.find_bar.open {
        if s.find_bar.show_replace {
            70.0
        } else {
            38.0
        }
    } else {
        38.0
    };
    let bottom_reserved_h = bottom_chrome_h + slot_bar_h;
    let workspace_h = (win_h - top_chrome_h - bottom_reserved_h).max(120.0);
    let editor_bottom_pad = 16.0;

    // Main editor canvas (single or split screen)
    let split_pane_w = if s.settings.split_screen && s.settings.split_horizontally {
        ((win_w - 1.5) * 0.5).max(180.0)
    } else {
        win_w.max(240.0)
    };
    let split_pane_h = if s.settings.split_screen && !s.settings.split_horizontally {
        ((workspace_h - 1.5) * 0.5).max(100.0)
    } else {
        workspace_h
    };
    let workspace = if s.settings.split_screen {
        let eph_theme = s.themes.resolve_for_space(&s.settings, false, system_dark);
        let slot_theme = s.themes.resolve_for_space(&s.settings, true, system_dark);
        let eph_note = s.current_ephemeral();
        let slot_note = s.current_slotted();
        let slot_paper = s.settings.slotted_paper_type.unwrap_or(s.settings.paper_type);

        let eph_pane = view_note_pane(
            false,
            &eph_note.id,
            &eph_note.content,
            s.settings.paper_type,
            &s.settings,
            eph_theme,
            &s.currency_rates,
            &s.extensions,
            &s.data_dir,
            &s.images,
            split_pane_w,
            split_pane_h,
            scale,
            editor_bottom_pad,
            if !s.active_pane_is_secondary {
                &s.find_bar.matches
            } else {
                &[]
            },
            if !s.active_pane_is_secondary {
                active_find.as_ref()
            } else {
                None
            },
            &s.primary_pane,
            s.cmd_held,
            !has_modal_open && !s.find_bar.open && !s.active_pane_is_secondary,
            s.compact_inline_images,
        );

        let slot_pane = view_note_pane(
            true,
            &slot_note.id,
            &slot_note.content,
            slot_paper,
            &s.settings,
            slot_theme,
            &s.currency_rates,
            &s.extensions,
            &s.data_dir,
            &s.images,
            split_pane_w,
            split_pane_h,
            scale,
            editor_bottom_pad,
            if s.active_pane_is_secondary {
                &s.find_bar.matches
            } else {
                &[]
            },
            if s.active_pane_is_secondary {
                active_find.as_ref()
            } else {
                None
            },
            &s.secondary_pane,
            s.cmd_held,
            !has_modal_open && !s.find_bar.open && s.active_pane_is_secondary,
            s.compact_inline_images,
        );

        let eph_accent = hex_to_color(&eph_theme.accent2_main);
        let slot_accent = hex_to_color(&slot_theme.accent5_main);
        let active_indicator = |accent: Color| {
            el()
                .key("pane-active-indicator")
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .h(3.0)
                .fill(accent)
        };

        let split_header = |key: &str, label: String, active: bool, t: &ThemePalette| {
            let ac = hex_to_color(&t.accent2_main);
            let ac_ink = contrast_ink(ac);
            let bar_bg = if t.is_dark_theme {
                hex_to_color(&t.background).mix(Color::WHITE, 0.04)
            } else {
                hex_to_color(&t.background_fade)
            };
            let line_c = if active {
                ac
            } else if t.is_dark_theme {
                Color::srgba_u8(255, 255, 255, 24)
            } else {
                hex_to_color(&t.type_hyper_light)
            };
            let pill_bg = if active {
                ac
            } else if t.is_dark_theme {
                Color::srgba_u8(46, 50, 52, 230)
            } else {
                hex_to_color(&t.background)
            };
            let pill_fg = if active {
                ac_ink
            } else {
                hex_to_color(&t.type_subtle_plus)
            };
            row()
                .key(key)
                .w_full()
                .h(24.0)
                .shrink_by(0.0)
                .px(10.0)
                .items_center()
                .justify_between()
                .fill(bar_bg)
                .border_sides([if active { 2.0 } else { 0.0 }, 0.0, 1.0, 0.0], line_c)
                .child(
                    el()
                        .h(17.0)
                        .px(6.0)
                        .center()
                        .radius(5.0)
                        .fill(pill_bg)
                        .child(
                            text(label)
                                .font(ui_text_style(10.0, active).mono())
                                .color(pill_fg)
                                .truncate(),
                        ),
                )
        };

        let mut eph_wrapped = col()
            .key("split-eph-wrap")
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .border(
                1.5,
                if !s.active_pane_is_secondary {
                    eph_accent.alpha(0.45)
                } else {
                    Color::TRANSPARENT
                },
            )
            .child(split_header(
                "split-eph-badge",
                "Notes".to_owned(),
                !s.active_pane_is_secondary,
                eph_theme,
            ))
            .child(eph_pane);
        if !s.active_pane_is_secondary {
            eph_wrapped = eph_wrapped.child(active_indicator(eph_accent));
        }

        let slot_badge_label = format!(
            "Slot {} · {}",
            s.active_slot.get() + 1,
            s.active_slot.planet_name()
        );
        let mut slot_wrapped = col()
            .key("split-slot-wrap")
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .border(
                1.5,
                if s.active_pane_is_secondary {
                    slot_accent.alpha(0.45)
                } else {
                    Color::TRANSPARENT
                },
            )
            .child(split_header(
                "split-slot-badge",
                slot_badge_label,
                s.active_pane_is_secondary,
                slot_theme,
            ))
            .child(slot_pane);
        if s.active_pane_is_secondary {
            slot_wrapped = slot_wrapped.child(active_indicator(slot_accent));
        }

        let split_divider = if active_theme.is_dark_theme {
            Color::srgba_u8(255, 255, 255, 36)
        } else {
            hex_to_color(&active_theme.type_superlight)
        };

        if s.settings.split_horizontally {
            row()
                .key("workspace-viewport")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(eph_wrapped)
                .child(el().w(1.5).h_full().fill(split_divider))
                .child(slot_wrapped)
        } else {
            col()
                .key("workspace-viewport")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(eph_wrapped.w_full())
                .child(el().w_full().h(1.5).fill(split_divider))
                .child(slot_wrapped.w_full())
        }
    } else {
        let note = if s.viewing_slotted {
            s.current_slotted()
        } else {
            s.current_ephemeral()
        };
        let paper = if s.viewing_slotted {
            s.settings.slotted_paper_type.unwrap_or(s.settings.paper_type)
        } else {
            s.settings.paper_type
        };
        let mut pane_wrap = el()
            .key("workspace-viewport")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(view_note_pane(
                false,
                &note.id,
                &note.content,
                paper,
                &s.settings,
                &active_theme,
                &s.currency_rates,
                &s.extensions,
                &s.data_dir,
                &s.images,
                win_w.max(240.0),
                workspace_h,
                scale,
                editor_bottom_pad,
                &s.find_bar.matches,
                active_find.as_ref(),
                &s.primary_pane,
                s.cmd_held,
                !has_modal_open && !s.find_bar.open,
                s.compact_inline_images,
            ));
        if s.viewing_slotted {
            pane_wrap = pane_wrap.child(
                el()
                    .key("slotted-edge-stripe")
                    .pin(None, Some(0.0), Some(0.0), Some(0.0))
                    .w(3.0)
                    .fill(hex_to_color(&active_theme.accent5_main).alpha(0.7)),
            );
        }
        pane_wrap
    };

    let mut main_stack = col()
        .key("main-stack")
        .w_full()
        .h_full()
        .min_h(0.0)
        .pt(top_chrome_h)
        .pb(bottom_reserved_h)
        .fill(root_bg)
        .on_window_focus(|s: &mut RustNotesApp, focused, _| {
            if focused {
                s.check_focus_regained(Utc::now());
            } else {
                s.flush_dirty_notes();
                s.top_chrome_hovered = false;
                s.bottom_chrome_hovered = false;
                s.slot_bar.hovered = false;
                s.export_menu_open = false;
                s.cmd_held = false;
                s.primary_pane.dismiss_popovers();
                s.secondary_pane.dismiss_popovers();
                s.focus_lost_at = Some(Utc::now());
                if s.settings.hide_on_blur {
                    s.window_visible = false;
                    if let Some(wh) = &s.window_handle {
                        wh.hide();
                    }
                }
            }
        })
        .on_drop_files(|s: &mut RustNotesApp, paths, tx| {
            s.handle_dropped_files(paths, tx.t());
        })
        .on_wheel_handler(WheelHandler::new(|s: &mut RustNotesApp, ev, tx| {
            let dx = ev.dx;
            let dy = ev.dy;
            if dx.abs() > dy.abs() * 1.35 && dx.abs() > 2.5 {
                let now = tx.t();
                s.swipe_accum_x += dx;
                if (now - s.last_swipe_secs) > 0.35 && s.swipe_accum_x.abs() >= 65.0 {
                    if s.swipe_accum_x > 0.0 {
                        s.step_newer_or_create();
                    } else {
                        s.step_older_or_create();
                    }
                    s.slot_bar.touch(now);
                    s.swipe_accum_x = 0.0;
                    s.last_swipe_secs = now;
                }
                return true;
            }
            s.swipe_accum_x *= 0.8;
            false
        }));

    // Single in-flow workspace child inside padded main-stack so Taffy takes the fast
    // single-child flex path while pinned top/bottom chrome bars never overlap editor text.
    main_stack = main_stack.child(workspace);

    if !has_modal_open {
        main_stack = main_stack.child(
            view_top_chrome(
                s,
                &active_theme,
                hairline,
                chrome_insets,
                titlebar_leading,
            )
            .pin(Some(0.0), Some(0.0), Some(0.0), None),
        );
    }

    if let Some(sb) = slot_bar_el {
        main_stack = main_stack.child(sb.pin(Some(0.0), None, Some(0.0), Some(bottom_chrome_h)));
    }

    // Bottom Find & Replace bar (docked cleanly below workspace)
    if let Some(find_el) = view_find_bar(&s.find_bar, &active_theme, win_w) {
        main_stack = main_stack.child(find_el.pin(Some(0.0), None, Some(0.0), Some(0.0)));
    }

    if !has_modal_open && !s.find_bar.open {
        main_stack = main_stack.child(
            view_bottom_chrome(s, &active_theme, hairline, win_w)
                .pin(Some(0.0), None, Some(0.0), Some(0.0)),
        );
    }

    // Export popup menu
    if s.export_menu_open {
        main_stack = main_stack.child(view_export_popup(s, &active_theme, hairline));
    }

    // Delete confirmation modal
    if s.confirm_delete_id.is_some() {
        main_stack = main_stack.child(view_delete_confirm_modal(&active_theme, win_w));
    }

    // Search modal
    if let Some(sp) = view_search_pane(
        &s.ephemeral,
        &s.slotted,
        &s.settings,
        &active_theme,
        &s.search_pane,
        win_w,
        win_h,
    ) {
        main_stack = main_stack.child(sp);
    }

    // Void recovery modal
    if let Some(vm) = view_void_modal(
        &s.void_notes_cache,
        &s.void_modal,
        &active_theme,
        win_w,
        win_h,
    ) {
        main_stack = main_stack.child(vm);
    }

    // Settings modal
    if let Some(sm) = view_settings_modal(
        &s.settings,
        &s.themes,
        &s.fonts,
        &s.extensions,
        &s.data_dir,
        &active_theme,
        &s.settings_ui,
        &s.update_state,
        &s.sync_state,
        win_w,
        win_h,
    ) {
        main_stack = main_stack.child(sm);
    }

    // Image navigation popover (from bottom "N images" pill)
    if s.image_nav_open && s.active_note_image_count() >= 2 && !has_modal_open {
        let is_sec = s.settings.split_screen && s.active_pane_is_secondary;
        let entries = s.pane_lightbox_entries(is_sec);
        if !entries.is_empty() {
            main_stack = main_stack.child(view_image_nav_popover(
                &entries,
                is_sec,
                s.compact_inline_images,
                &s.images,
                &active_theme,
                win_w,
                win_h,
                scale,
            ));
        }
    }

    // Image lightbox modal
    if let Some(lb) = &s.lightbox_image {
        let pos = s.lightbox_position();
        main_stack = main_stack.child(view_image_lightbox(
            lb,
            s.lightbox_zoom,
            pos,
            &s.images,
            &active_theme,
            win_w,
            win_h,
            scale,
        ));
    }

    // Toast notification pill
    if let Some((msg, _)) = &s.toast {
        let toast_bg = if active_theme.is_dark_theme {
            Color::srgba_u8(46, 50, 52, 240)
        } else {
            hex_to_color(&active_theme.type_main).alpha(0.92)
        };
        let toast_fg = if active_theme.is_dark_theme {
            hex_to_color(&active_theme.type_highlight)
        } else {
            hex_to_color(&active_theme.background)
        };
        main_stack = main_stack.child(
            row()
                .key("toast-anchor")
                .pin(Some(0.0), None, Some(0.0), Some(56.0))
                .justify_center()
                .child(
                    el()
                        .key("toast-pill")
                        .px(14.0)
                        .py(6.0)
                        .radius(14.0)
                        .fill(toast_bg)
                        .shadow(4.0, 14.0, Color::srgba_u8(0, 0, 0, 90))
                        .child(text(msg.clone()).font(ui_text_style(11.5, true)).color(toast_fg)),
                ),
        );
    }

    main_stack
}

fn view_top_chrome(
    s: &RustNotesApp,
    theme: &ThemePalette,
    hairline: Color,
    insets: rune::ChromeInsets,
    titlebar_leading: f32,
) -> El {
    let fg = hex_to_color(&theme.type_main);
    let accent = hex_to_color(&theme.accent2_main);
    let bar_bg = if theme.is_dark_theme {
        hex_to_color(&theme.background).mix(Color::WHITE, 0.03)
    } else {
        hex_to_color(&theme.background_fade).mix(hex_to_color(&theme.background), 0.35)
    };
    let pill_bg = if theme.is_dark_theme {
        Color::srgba_u8(46, 50, 52, 235)
    } else {
        hex_to_color(&theme.background)
    };
    let border = if theme.is_dark_theme {
        Color::srgba_u8(255, 255, 255, 38)
    } else {
        hex_to_color(&theme.type_hyper_light)
    };

    let space_label = if s.settings.split_screen {
        "Split"
    } else if s.viewing_slotted {
        s.active_slot.planet_name()
    } else {
        "Notes"
    };

    let accent_ink = contrast_ink(accent);
    let top_btn = |key: &str, label: &str, active: bool| {
        el()
            .key(key)
            .role("button")
            .label(label)
            .h(24.0)
            .px(8.0)
            .center()
            .radius(12.0)
            .fill(if active { accent } else { pill_bg })
            .border(1.0, if active { accent } else { border })
            .hover(if active {
                accent.brightness(1.06)
            } else {
                accent.alpha(0.16)
            })
            .cursor(Cursor::Pointer)
            .child(
                text(label)
                    .font(ui_text_style(11.0, active))
                    .color(if active { accent_ink } else { fg }),
            )
    };

    let chrome_alpha = if s.top_chrome_visible() { 1.0 } else { 0.0 };

    let left = row()
        .key("top-chrome-left")
        .gap(5.0)
        .items_center()
        .opacity(chrome_alpha)
        .motion(motion::SNAPPY)
        .child(
            top_btn(
                "top-btn-space",
                space_label,
                s.viewing_slotted || s.settings.split_screen,
            )
            .help(format!("Swap Notes & Slotted ({})", format_shortcut("T")))
            .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                s.swap_space();
                s.slot_bar.touch(tx.t());
                s.focus_active_editor(tx);
            }),
        )
        .child(
            top_btn("top-btn-search", "Search", false)
                .help(format!("Search Notes ({})", format_shortcut("F")))
                .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                    s.find_bar.close();
                    s.search_pane.open_pane(s.viewing_slotted);
                    tx.focus(SEARCH_INPUT_KEY, false);
                }),
        );

    let center = if let Some(tp) = view_timer_pill(&s.timer, theme) {
        tp
    } else {
        el().grow(1.0).h(24.0).window_drag()
    };

    let mut right = row()
        .key("top-chrome-right")
        .gap(5.0)
        .items_center()
        .opacity(chrome_alpha)
        .motion(motion::SNAPPY);
    if let UpdateState::Available(ref u) = s.update_state {
        let label = format!("Update v{}", u.version);
        right = right.child(
            top_btn("top-btn-update", &label, true).on_press(|s: &mut RustNotesApp| {
                s.open_settings_tab(SettingsTab::General);
            }),
        );
    }
    let right = right
        .child(
            top_btn("top-btn-void", "Void", false)
                .help("Open The Void (deleted notes)")
                .on_press(|s: &mut RustNotesApp| {
                    s.open_void_modal();
                }),
        )
        .child(
            top_btn("top-btn-settings", "Settings", false)
                .help(format!("Open Settings ({})", format_shortcut(",")))
                .on_press(|s: &mut RustNotesApp| {
                    s.open_settings();
                }),
        )
        .child(
            top_btn(
                "top-btn-pin",
                if s.settings.pinned { "Pinned" } else { "Pin" },
                s.settings.pinned,
            )
            .help(format!("Toggle Always on Top ({})", format_shortcut("P")))
            .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                s.toggle_pin(tx.t());
            }),
        );

    let bar_h = insets.height.max(36.0) + insets.top;
    let pad_left = if titlebar_leading > 0.0 {
        titlebar_leading + 10.0
    } else {
        12.0
    };
    let pad_right = if insets.trailing > 0.0 {
        insets.trailing + 10.0
    } else {
        12.0
    };

    let bg_layer = el()
        .key("top-chrome-bg")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(bar_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], hairline)
        .opacity(chrome_alpha)
        .motion(motion::SNAPPY);

    let content_row = row()
        .key("top-chrome-row")
        .w_full()
        .h_full()
        .pt(insets.top)
        .pl(pad_left)
        .pr(pad_right)
        .gap(6.0)
        .items_center()
        .justify_between()
        .child(left)
        .child(center)
        .child(right);

    let mut bar = el()
        .key("top-chrome-bar")
        .w_full()
        .h(bar_h)
        .shrink_by(0.0)
        .hit()
        .wheel_passes_below()
        .window_drag()
        .on_hover_change(|s: &mut RustNotesApp, h, _| {
            s.on_chrome_hover_change(true, h);
        })
        .child(bg_layer)
        .child(content_row);
    if s.chrome_hover_suppressed {
        bar = bar.on_pointer_move_local(|s: &mut RustNotesApp, ev, _| {
            s.on_chrome_pointer_move(true, [ev.window_x, ev.window_y]);
        });
    }
    bar
}

fn view_bottom_chrome(
    s: &RustNotesApp,
    theme: &ThemePalette,
    hairline: Color,
    win_w: f32,
) -> El {
    let fg = hex_to_color(&theme.type_main);
    let accent = hex_to_color(&theme.accent2_main);
    let bar_bg = if theme.is_dark_theme {
        hex_to_color(&theme.background).mix(Color::WHITE, 0.03)
    } else {
        hex_to_color(&theme.background_fade).mix(hex_to_color(&theme.background), 0.35)
    };
    let pill_bg = if theme.is_dark_theme {
        Color::srgba_u8(46, 50, 52, 235)
    } else {
        hex_to_color(&theme.background)
    };
    let border = if theme.is_dark_theme {
        Color::srgba_u8(255, 255, 255, 38)
    } else {
        hex_to_color(&theme.type_hyper_light)
    };

    let counter_text = if s.viewing_slotted && !s.settings.split_screen {
        format!("Slot {} / 9 · {}", s.active_slot.get() + 1, s.active_slot.planet_name())
    } else if s.settings.show_note_count {
        format!("{} / {}", s.ephemeral_idx + 1, s.ephemeral.len())
    } else {
        String::new()
    };
    let img_count = s.active_note_image_count();
    let accent_ink = contrast_ink(accent);

    let mut left = row().gap(6.0).items_center();
    if !counter_text.is_empty() {
        left = left.child(
            el()
                .key("bot-note-counter")
                .h(24.0)
                .px(8.0)
                .center()
                .radius(12.0)
                .fill(pill_bg)
                .border(1.0, border)
                .child(
                    text(counter_text)
                        .font(ui_text_style(11.0, false).mono())
                        .color(fg),
                ),
        );
    }
    if img_count >= 2 {
        let img_label = if win_w >= 540.0 {
            if s.compact_inline_images {
                format!("{img_count} images · Compact ▾")
            } else {
                format!("{img_count} images ▴")
            }
        } else {
            format!("{img_count} imgs ▴")
        };
        let active_nav = s.image_nav_open || s.compact_inline_images;
        left = left.child(
            el()
                .key("bot-images-pill")
                .role("button")
                .label(format!("Navigate {img_count} images in note"))
                .help("Open image gallery & compact view toggle")
                .shrink_by(0.0)
                .h(24.0)
                .px(8.0)
                .center()
                .radius(12.0)
                .fill(if active_nav { accent } else { pill_bg })
                .border(1.0, if active_nav { accent } else { accent.alpha(0.55) })
                .hover(if active_nav {
                    accent.brightness(1.06)
                } else {
                    accent.alpha(0.18)
                })
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut RustNotesApp| {
                    s.export_menu_open = false;
                    s.image_nav_open = !s.image_nav_open;
                })
                .child(
                    text(img_label)
                        .font(ui_text_style(11.0, true).mono())
                        .color(if active_nav { accent_ink } else { fg }),
                ),
        );
    }
    if s.autopaste.active {
        left = left.child(
            el()
                .key("bot-autopaste-pill")
                .role("button")
                .label("Stop AutoPaste")
                .help("Stop AutoPaste capture")
                .h(24.0)
                .px(8.0)
                .center()
                .radius(12.0)
                .fill(accent)
                .border(1.0, accent)
                .hover(accent.brightness(1.06))
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                    s.autopaste.stop();
                    s.show_toast("AutoPaste stopped", tx.t());
                })
                .child(
                    text("AutoPaste ON ×")
                        .font(ui_text_style(10.5, true))
                        .color(accent_ink),
                ),
        );
    }

    let circle_btn = |key: &str, glyph: &str, label: String, active: bool| {
        el()
            .key(key)
            .role("button")
            .label(label.clone())
            .help(label)
            .size(26.0, 26.0)
            .radius(13.0)
            .center()
            .fill(if active { accent } else { pill_bg })
            .border(1.0, if active { accent } else { border })
            .hover(if active {
                accent.brightness(1.06)
            } else {
                accent.alpha(0.18)
            })
            .cursor(Cursor::Pointer)
            .child(
                text(glyph)
                    .font(ui_text_style(13.0, true))
                    .color(if active { accent_ink } else { fg }),
            )
    };

    let img_icon_color = fg;
    let img_icon = canvas_with(move |[w, h], _scale| {
        let left = 2.0;
        let top = 2.5;
        let right = w - 2.0;
        let bot = h - 2.5;
        Shape::new()
            .line([left, top], [right, top], 1.2, LineCap::Round, img_icon_color)
            .line([right, top], [right, bot], 1.2, LineCap::Round, img_icon_color)
            .line([right, bot], [left, bot], 1.2, LineCap::Round, img_icon_color)
            .line([left, bot], [left, top], 1.2, LineCap::Round, img_icon_color)
            .line(
                [left + 1.2, bot - 1.2],
                [left + 4.2, bot - 4.4],
                1.15,
                LineCap::Round,
                img_icon_color.alpha(0.9),
            )
            .line(
                [left + 4.2, bot - 4.4],
                [left + 6.4, bot - 2.4],
                1.15,
                LineCap::Round,
                img_icon_color.alpha(0.9),
            )
            .line(
                [left + 6.4, bot - 2.4],
                [right - 2.2, bot - 5.2],
                1.15,
                LineCap::Round,
                img_icon_color.alpha(0.9),
            )
            .line(
                [right - 2.2, bot - 5.2],
                [right - 1.0, bot - 1.2],
                1.15,
                LineCap::Round,
                img_icon_color.alpha(0.9),
            )
    })
    .size(14.0, 14.0);

    let img_btn_label = format!("Insert Image ({})", format_shortcut("Shift+I"));
    let prev_btn_label = format!("Previous / Newer Note ({})", format_shortcut("["));
    let next_btn_label = format!("Next / New Note at End ({})", format_shortcut("]"));
    let split_btn_label = format!("Toggle Split Screen ({})", format_shortcut("Shift+T"));
    let del_btn_label = format!("Delete Note ({})", format_shortcut("D"));
    let export_btn_label = format!("Export & Actions ({})", format_shortcut("S"));

    let mut right = row()
        .gap(6.0)
        .items_center()
        .child(
            el()
                .key("bot-btn-image")
                .role("button")
                .label(img_btn_label.clone())
                .help(img_btn_label)
                .size(26.0, 26.0)
                .radius(13.0)
                .center()
                .fill(pill_bg)
                .border(1.0, border)
                .hover(accent.alpha(0.18))
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                    s.pick_images_to_insert(tx);
                })
                .child(img_icon),
        )
        .child(
            circle_btn("bot-btn-prev", "‹", prev_btn_label, false).on_press(
                |s: &mut RustNotesApp, tx: &mut Tx| {
                    s.step_newer_or_create();
                    s.slot_bar.touch(tx.t());
                    s.focus_active_editor(tx);
                },
            ),
        )
        .child(
            circle_btn("bot-btn-next", "›", next_btn_label, false).on_press(
                |s: &mut RustNotesApp, tx: &mut Tx| {
                    s.step_older_or_create();
                    s.slot_bar.touch(tx.t());
                    s.focus_active_editor(tx);
                },
            ),
        )
        .child({
            let split_active = s.settings.split_screen;
            let pane_stroke = if split_active { accent_ink } else { fg };
            let pane_fill = if split_active {
                accent_ink.alpha(0.22)
            } else {
                Color::TRANSPARENT
            };
            let split_icon = row()
                .gap(2.0)
                .items_center()
                .child(
                    el()
                        .size(4.5, 10.0)
                        .radius(1.5)
                        .border(1.2, pane_stroke)
                        .fill(pane_fill),
                )
                .child(
                    el()
                        .size(4.5, 10.0)
                        .radius(1.5)
                        .border(1.2, pane_stroke)
                        .fill(pane_fill),
                );
            el()
                .key("bot-btn-split")
                .role("button")
                .label(split_btn_label.clone())
                .help(split_btn_label)
                .size(26.0, 26.0)
                .radius(13.0)
                .center()
                .fill(if split_active { accent } else { pill_bg })
                .border(1.0, if split_active { accent } else { border })
                .hover(if split_active {
                    accent.brightness(1.06)
                } else {
                    accent.alpha(0.18)
                })
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                    s.toggle_split_screen();
                    s.slot_bar.touch(tx.t());
                    s.focus_active_editor(tx);
                })
                .child(split_icon)
        });

    if s.deletable_current_note_id().is_some() {
        let icon_color = fg;
        let trash_icon = canvas_with(move |[w, h], _scale| {
            let cx = w * 0.5;
            let cy = h * 0.5;
            let top = cy - 4.8;
            let lid = cy - 3.0;
            let bot = cy + 4.6;
            Shape::new()
                .line([cx - 1.8, top], [cx + 1.8, top], 1.25, LineCap::Round, icon_color)
                .line([cx - 4.4, lid], [cx + 4.4, lid], 1.25, LineCap::Round, icon_color)
                .line([cx - 3.3, lid + 0.3], [cx - 2.7, bot], 1.2, LineCap::Round, icon_color)
                .line([cx + 3.3, lid + 0.3], [cx + 2.7, bot], 1.2, LineCap::Round, icon_color)
                .line([cx - 2.7, bot], [cx + 2.7, bot], 1.2, LineCap::Round, icon_color)
                .line(
                    [cx - 1.1, lid + 2.1],
                    [cx - 0.9, bot - 1.8],
                    1.0,
                    LineCap::Round,
                    icon_color.alpha(0.85),
                )
                .line(
                    [cx + 1.1, lid + 2.1],
                    [cx + 0.9, bot - 1.8],
                    1.0,
                    LineCap::Round,
                    icon_color.alpha(0.85),
                )
        })
        .size(14.0, 14.0);

        right = right.child(
            el()
                .key("bot-btn-delete")
                .role("button")
                .label(del_btn_label.clone())
                .help(del_btn_label)
                .size(26.0, 26.0)
                .radius(13.0)
                .center()
                .fill(pill_bg)
                .border(1.0, border)
                .hover(Color::srgba_u8(215, 68, 76, 40))
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                    s.request_delete_current_note(tx.t(), tx);
                })
                .child(trash_icon),
        );
    }

    let export_icon_color = if s.export_menu_open { accent_ink } else { fg };
    let export_icon = canvas_with(move |[w, h], _scale| {
        let cx = w * 0.5;
        let top = 2.0;
        let mid_y = 6.2;
        let bot = h - 2.0;
        let left = 2.5;
        let right = w - 2.5;
        Shape::new()
            // Upward arrow shaft + chevron
            .line([cx, top], [cx, bot - 3.6], 1.3, LineCap::Round, export_icon_color)
            .line([cx - 2.6, top + 2.6], [cx, top], 1.3, LineCap::Round, export_icon_color)
            .line([cx + 2.6, top + 2.6], [cx, top], 1.3, LineCap::Round, export_icon_color)
            // Tray base
            .line([left, mid_y], [left, bot], 1.25, LineCap::Round, export_icon_color)
            .line([left, bot], [right, bot], 1.25, LineCap::Round, export_icon_color)
            .line([right, mid_y], [right, bot], 1.25, LineCap::Round, export_icon_color)
    })
    .size(14.0, 14.0);

    let right = right.child(
        el()
            .key("bot-btn-export")
            .role("button")
            .label(export_btn_label.clone())
            .help(export_btn_label)
            .size(26.0, 26.0)
            .radius(13.0)
            .center()
            .fill(if s.export_menu_open { accent } else { pill_bg })
            .border(1.0, if s.export_menu_open { accent } else { border })
            .hover(if s.export_menu_open {
                accent.brightness(1.06)
            } else {
                accent.alpha(0.18)
            })
            .cursor(Cursor::Pointer)
            .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                s.export_menu_open = !s.export_menu_open;
                if !s.export_menu_open {
                    s.focus_active_editor(tx);
                }
            })
            .child(export_icon),
    );

    let chrome_alpha = if s.bottom_chrome_visible() { 1.0 } else { 0.0 };

    let content = row()
        .key("bottom-chrome-content")
        .w_full()
        .h_full()
        .px(14.0)
        .items_center()
        .justify_between()
        .fill(bar_bg)
        .border_sides([1.0, 0.0, 0.0, 0.0], hairline)
        .opacity(chrome_alpha)
        .motion(motion::SNAPPY)
        .child(left)
        .child(right);

    let mut bar = el()
        .key("bottom-chrome-bar")
        .w_full()
        .h(38.0)
        .shrink_by(0.0)
        .hit()
        .wheel_passes_below()
        .on_hover_change(|s: &mut RustNotesApp, h, _| {
            s.on_chrome_hover_change(false, h);
        })
        .child(content);
    if s.chrome_hover_suppressed {
        bar = bar.on_pointer_move_local(|s: &mut RustNotesApp, ev, _| {
            s.on_chrome_pointer_move(false, [ev.window_x, ev.window_y]);
        });
    }
    bar
}

fn view_export_popup(s: &RustNotesApp, theme: &ThemePalette, hairline: Color) -> El {
    let bg = if theme.is_dark_theme {
        Color::srgb_u8(44, 48, 49)
    } else {
        hex_to_color(&theme.background_fade)
    };
    let fg = hex_to_color(&theme.type_main);
    let accent = hex_to_color(&theme.accent2_main);

    let item = |key: &str, label: &str| {
        el()
            .key(key)
            .role("button")
            .label(label)
            .w_full()
            .px(10.0)
            .py(6.0)
            .radius(6.0)
            .hover(accent.alpha(0.16))
            .cursor(Cursor::Pointer)
            .child(text(label).font(ui_text_style(12.0, false)).color(fg))
    };

    let mut menu = col()
        .key("export-popup-menu")
        .pin(None, None, Some(14.0), Some(44.0))
        .w(196.0)
        .padding(6.0)
        .gap(2.0)
        .radius(10.0)
        .fill(bg)
        .border(1.0, hairline)
        .shadow(6.0, 18.0, Color::srgba_u8(0, 0, 0, 95))
        .no_window_drag()
        .child(item("exp-m-txt", "Export Plain Text (.txt)").on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.export_menu_open = false;
            s.export_current_note(ExportDestination::PlainText, tx.t());
        }))
        .child(item("exp-m-md", "Export Markdown (.md)").on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.export_menu_open = false;
            s.export_current_note(ExportDestination::Markdown, tx.t());
        }))
        .child(item("exp-m-pdf", "Export PDF (.pdf)").on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.export_menu_open = false;
            s.export_current_note(ExportDestination::Pdf, tx.t());
        }))
        .child(item("exp-m-obs", "Send to Obsidian").on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.export_menu_open = false;
            s.export_current_note(ExportDestination::Obsidian, tx.t());
        }))
        .child(item("exp-m-bear", "Send to Bear").on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.export_menu_open = false;
            s.export_current_note(ExportDestination::Bear, tx.t());
        }))
        .child(item("exp-m-zip", "Export All Notes (.zip)").on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.export_menu_open = false;
            s.export_all_zip(tx.t());
        }))
        .child(el().w_full().h(1.0).my(3.0).fill(hairline))
        .child(item("exp-m-ocr", "OCR Image from Clipboard").on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.export_menu_open = false;
            s.run_ocr_from_clipboard(tx.t());
        }))
        .child(item("exp-m-img-file", "Insert Image…").on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.export_menu_open = false;
            s.pick_images_to_insert(tx);
        }))
        .child(item("exp-m-img-clip", "Paste Image from Clipboard").on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.export_menu_open = false;
            s.paste_image_from_clipboard(tx.t());
        }));

    if s.deletable_current_note_id().is_some() {
        let danger = Color::srgb_u8(215, 68, 76);
        menu = menu
            .child(el().w_full().h(1.0).my(3.0).fill(hairline))
            .child(
                el()
                    .key("exp-m-delete")
                    .role("button")
                    .label("Delete Note")
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .radius(6.0)
                    .hover(Color::srgba_u8(215, 68, 76, 36))
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                        s.request_delete_current_note(tx.t(), tx);
                    })
                    .child(text("Delete Note").font(ui_text_style(12.0, false)).color(danger)),
            );
    }

    el()
        .key("export-popup-layer")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(
            el()
                .key("export-popup-backdrop")
                .label("Close menu")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .on_background_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                    s.export_menu_open = false;
                    s.focus_active_editor(tx);
                })
                .on_secondary_press(|s: &mut RustNotesApp, _, tx: &mut Tx| {
                    s.export_menu_open = false;
                    s.focus_active_editor(tx);
                }),
        )
        .child(menu)
}

fn view_delete_confirm_modal(theme: &ThemePalette, win_w: f32) -> El {
    let bg = hex_to_color(&theme.background);
    let border = hex_to_color(&theme.type_hyper_light);
    let fg = hex_to_color(&theme.type_main);
    let subtle = hex_to_color(&theme.type_subtle);
    let danger = Color::srgb_u8(215, 68, 76);

    let panel = col()
        .key("delete-confirm-panel")
        .role("dialog")
        .label("Confirm delete note")
        .w((win_w - 24.0).clamp(260.0, 320.0))
        .padding(16.0)
        .gap(12.0)
        .radius(12.0)
        .fill(bg)
        .border(1.0, border)
        .shadow(8.0, 24.0, Color::srgba_u8(0, 0, 0, 120))
        .on_press(|_: &mut RustNotesApp| {})
        .child(text("Move note to The Void?").font(ui_text_style(14.0, true)).color(fg))
        .child(
            text("You can restore deleted notes from The Void later.")
                .font(ui_text_style(12.0, false))
                .color(subtle)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    el()
                        .key("del-cancel")
                        .role("button")
                        .label("Cancel")
                        .px(12.0)
                        .py(6.0)
                        .radius(7.0)
                        .fill(hex_to_color(&theme.background_fade))
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                            s.cancel_pending_delete(tx);
                        })
                        .child(text("Cancel").font(ui_text_style(12.0, false)).color(fg)),
                )
                .child(
                    el()
                        .key("del-confirm")
                        .role("button")
                        .label("Move to Void")
                        .px(12.0)
                        .py(6.0)
                        .radius(7.0)
                        .fill(danger)
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                            s.confirm_pending_delete(tx.t(), tx);
                        })
                        .child(
                            text("Move to Void")
                                .font(ui_text_style(12.0, true))
                                .color(Color::WHITE),
                        ),
                ),
        );

    el()
        .key("delete-confirm-backdrop")
        .label("Close modal")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .w_full()
        .h_full()
        .padding(12.0)
        .center()
        .fill(if theme.is_dark_theme {
            Color::srgba_u8(0, 0, 0, 205)
        } else {
            Color::srgba_u8(20, 18, 16, 155)
        })
        .backdrop_blur(4.0)
        .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.cancel_pending_delete(tx);
        })
        .child(panel)
}

#[allow(clippy::too_many_arguments)]
fn view_image_lightbox(
    lb: &LightboxImage,
    zoom: LightboxZoom,
    position: Option<(usize, usize)>,
    images: &AppImageCache,
    theme: &ThemePalette,
    win_w: f32,
    win_h: f32,
    scale: f32,
) -> El {
    let panel_bg = if theme.is_dark_theme {
        Color::srgb_u8(32, 35, 37)
    } else {
        hex_to_color(&theme.background)
    };
    let well_bg = if theme.is_dark_theme {
        Color::srgb_u8(20, 22, 24)
    } else {
        hex_to_color(&theme.background_fade)
    };
    let border = if theme.is_dark_theme {
        Color::srgba_u8(255, 255, 255, 36)
    } else {
        hex_to_color(&theme.type_hyper_light)
    };
    let pill_bg = if theme.is_dark_theme {
        Color::srgb_u8(46, 50, 54)
    } else {
        hex_to_color(&theme.background_fade)
    };
    let pill_border = if theme.is_dark_theme {
        Color::srgba_u8(255, 255, 255, 48)
    } else {
        Color::srgba_u8(0, 0, 0, 42)
    };
    let fg = hex_to_color(&theme.type_main);
    let secondary_fg = if theme.is_dark_theme {
        Color::srgb_u8(180, 190, 194)
    } else {
        hex_to_color(&theme.type_subtle_plus)
    };
    let accent = if theme.is_dark_theme {
        Color::srgb_u8(122, 208, 255)
    } else {
        Color::srgb_u8(22, 92, 132)
    };
    let warn = if theme.is_dark_theme {
        Color::srgb_u8(245, 183, 89)
    } else {
        Color::srgb_u8(154, 82, 0)
    };
    let danger = if theme.is_dark_theme {
        Color::srgb_u8(255, 158, 153)
    } else {
        Color::srgb_u8(153, 20, 20)
    };

    let file_exists = lb.path.exists();
    let full_img = file_exists.then(|| images.load_full(&lb.path, scale));
    let decode_err = full_img
        .as_ref()
        .and_then(|img| img.error().map(|e| e.to_string()));
    let is_ready = full_img
        .as_ref()
        .is_some_and(|img| img.is_ready() && img.error().is_none());
    let filename = lb
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image")
        .to_owned();

    let pad_x = if win_w < 520.0 { 12.0 } else { 28.0 };
    let pad_y = if win_h < 360.0 { 12.0 } else { 32.0 };
    let panel_w = (win_w - pad_x * 2.0).clamp(280.0, 960.0);
    let panel_h = (win_h - pad_y * 2.0).clamp(220.0, 720.0);
    let header_h = 42.0_f32;
    let footer_h = 36.0_f32;
    let canvas_h = (panel_h - header_h - footer_h - 2.0).max(120.0);

    let intrinsic_dims = if is_ready {
        full_img
            .as_ref()
            .and_then(Image::intrinsic_size)
            .filter(|&[w, h]| w > 0.0 && h > 0.0)
    } else {
        None
    };

    let avail_w = (panel_w - 32.0).max(120.0);
    let avail_h = (canvas_h - 32.0).max(100.0);
    let (render_w, render_h, effective_zoom) = match intrinsic_dims {
        Some([iw, ih]) => {
            let nat_w = iw.max(1.0);
            let nat_h = ih.max(1.0);
            let fit_ratio = (avail_w / nat_w).min(avail_h / nat_h);
            // Never blur-upscale small screenshots past crisp 1:1 native pixels in Fit mode.
            let fit_scale = fit_ratio.min(1.0);
            let eff = match zoom {
                LightboxZoom::Fit => fit_scale,
                LightboxZoom::Scale(z) => z.clamp(0.25, 4.0),
            };
            (
                (nat_w * eff).round().max(1.0),
                (nat_h * eff).round().max(1.0),
                eff,
            )
        }
        None => (avail_w, avail_h, 1.0),
    };

    let img_for_copy = full_img
        .as_ref()
        .filter(|i| i.is_ready() && i.error().is_none())
        .cloned();
    let copy_is_loading = file_exists && decode_err.is_none() && !is_ready;
    let path_for_open = lb.path.clone();
    let path_for_ocr = lb.path.clone();
    let is_sec = lb.is_secondary;
    let ocr_after = lb.markdown_range.end;
    let remove_range = lb.markdown_range.clone();

    let compact = panel_w < 520.0;
    let btn_px = if compact { 7.0 } else { 9.0 };
    let tool_btn = |key: &str,
                    label: &str,
                    a11y: &str,
                    tint: Color,
                    btn_fill: Color,
                    btn_border: Color,
                    hover_bg: Color| {
        el()
            .key(key)
            .role("button")
            .label(a11y)
            .shrink_by(0.0)
            .h(26.0)
            .px(btn_px)
            .center()
            .radius(6.0)
            .fill(btn_fill)
            .border(1.0, btn_border)
            .hover(hover_bg)
            .cursor(Cursor::Pointer)
            .child(text(label).font(ui_text_style(11.5, true)).color(tint))
    };

    let mut title_row = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .items_center()
        .child(
            text(lb.alt.clone())
                .font(ui_text_style(12.5, true))
                .color(fg)
                .truncate()
                .shrink(),
        );
    if let Some([iw, ih]) = intrinsic_dims {
        title_row = title_row.child(
            el()
                .key("lightbox-dims-badge")
                .shrink_by(0.0)
                .h(20.0)
                .px(7.0)
                .center()
                .radius(5.0)
                .fill(pill_bg)
                .border(1.0, pill_border)
                .child(
                    text(format!("{} × {}", iw.round() as u32, ih.round() as u32))
                        .font(ui_text_style(10.5, false).mono())
                        .color(secondary_fg),
                ),
        );
    }

    let header = row()
        .key("lightbox-header")
        .w_full()
        .h(header_h)
        .shrink_by(0.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .justify_between()
        .child(title_row)
        .child(
            row()
                .key("lightbox-actions")
                .gap(5.0)
                .shrink_by(0.0)
                .items_center()
                .child(
                    tool_btn(
                        "lightbox-copy",
                        "Copy",
                        "Copy image to clipboard",
                        fg,
                        pill_bg,
                        pill_border,
                        accent.alpha(0.16),
                    )
                    .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                        if let Some(img) = img_for_copy.as_ref() {
                            tx.copy_image(img);
                            s.show_toast("Copied image", tx.t());
                        } else if copy_is_loading {
                            s.show_toast("Image still loading", tx.t());
                        } else {
                            s.show_toast("Image unavailable", tx.t());
                        }
                    }),
                )
                .child(
                    tool_btn(
                        "lightbox-ocr",
                        "OCR",
                        "Extract text from image with OCR",
                        fg,
                        pill_bg,
                        pill_border,
                        accent.alpha(0.16),
                    )
                    .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                        s.ocr_image_at_path(&path_for_ocr, is_sec, ocr_after, tx.t());
                        s.close_image_lightbox(tx);
                    }),
                )
                .child(
                    tool_btn(
                        "lightbox-open",
                        "Open",
                        "Open image in default viewer",
                        fg,
                        pill_bg,
                        pill_border,
                        accent.alpha(0.16),
                    )
                    .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                        let _ = tx.open_path(&path_for_open);
                        s.show_toast("Opened image", tx.t());
                    }),
                )
                .child(
                    tool_btn(
                        "lightbox-remove",
                        "Remove",
                        "Remove image from note",
                        danger,
                        danger.alpha(0.14),
                        danger.alpha(0.52),
                        danger.alpha(0.24),
                    )
                    .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                        s.remove_image_in_pane(is_sec, remove_range.clone(), tx.t());
                        s.focus_active_editor(tx);
                    }),
                )
                .child(
                    tool_btn(
                        "lightbox-close",
                        "Close",
                        "Close lightbox (Escape)",
                        fg,
                        pill_bg,
                        pill_border,
                        accent.alpha(0.2),
                    )
                    .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                        s.close_image_lightbox(tx);
                    }),
                ),
        );

    let canvas = if !file_exists || decode_err.is_some() {
        let is_missing = !file_exists;
        let badge_color = if is_missing { warn } else { danger };
        let err_title = if is_missing {
            "Missing image — file not found"
        } else {
            "Could not decode image"
        };
        let err_message = if is_missing {
            "The linked image file could not be found on disk.".to_owned()
        } else {
            decode_err.unwrap_or_else(|| "Failed to decode image".to_owned())
        };
        let path_for_retry = lb.path.clone();
        let remove_range_err = lb.markdown_range.clone();
        let relocate_range_err = lb.markdown_range.clone();
        let relocate_alt_err = lb.alt.clone();
        let err_card_w = (panel_w - 48.0).clamp(240.0, 420.0);

        let mut err_actions = row().gap(8.0).items_center();
        if is_missing {
            err_actions = err_actions.child(
                el()
                    .key("lightbox-error-relocate")
                    .role("button")
                    .label("Relocate missing image file")
                    .px(12.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(pill_bg)
                    .border(1.0, accent.alpha(0.55))
                    .hover(accent.alpha(0.22))
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                        s.open_relocate_image_picker(
                            is_sec,
                            relocate_range_err.clone(),
                            relocate_alt_err.clone(),
                            tx,
                        );
                    })
                    .child(
                        text("Relocate")
                            .font(ui_text_style(11.5, true))
                            .color(accent),
                    ),
            );
        }
        err_actions = err_actions
            .child(
                el()
                    .key("lightbox-error-retry")
                    .role("button")
                    .label("Retry loading image")
                    .px(12.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(pill_bg)
                    .border(1.0, if is_missing { pill_border } else { accent.alpha(0.5) })
                    .hover(accent.alpha(0.22))
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                        s.images.invalidate(&path_for_retry);
                        if path_for_retry.exists() {
                            s.show_toast("Retrying image…", tx.t());
                        } else {
                            s.show_toast("Image still missing", tx.t());
                        }
                    })
                    .child(
                        text("Retry")
                            .font(ui_text_style(11.5, true))
                            .color(if is_missing { fg } else { accent }),
                    ),
            )
            .child(
                el()
                    .key("lightbox-error-remove")
                    .role("button")
                    .label("Remove broken image")
                    .px(12.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(danger.alpha(0.14))
                    .border(1.0, danger.alpha(0.52))
                    .hover(danger.alpha(0.24))
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                        s.remove_image_in_pane(is_sec, remove_range_err.clone(), tx.t());
                        s.focus_active_editor(tx);
                    })
                    .child(
                        text("Remove")
                            .font(ui_text_style(11.5, true))
                            .color(danger),
                    ),
            );

        el()
            .key("image-lightbox-canvas")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(16.0)
            .center()
            .fill(well_bg)
            .child(
                col()
                    .key("lightbox-error")
                    .w(err_card_w)
                    .padding(18.0)
                    .gap(10.0)
                    .items_center()
                    .radius(10.0)
                    .fill(panel_bg)
                    .border(1.0, badge_color.alpha(0.55))
                    .child(
                        el()
                            .size(32.0, 32.0)
                            .radius(16.0)
                            .center()
                            .fill(badge_color.alpha(0.18))
                            .border(1.0, badge_color.alpha(0.6))
                            .child(text("!").font(ui_text_style(16.0, true)).color(badge_color)),
                    )
                    .child(text(err_title).font(ui_text_style(13.5, true)).color(fg))
                    .child(
                        text(filename)
                            .font(ui_text_style(11.0, false).mono())
                            .color(secondary_fg)
                            .truncate(),
                    )
                    .child(
                        text(err_message)
                            .font(ui_text_style(11.5, false))
                            .color(secondary_fg)
                            .wrap(),
                    )
                    .child(err_actions),
            )
    } else if !is_ready {
        el()
            .key("image-lightbox-canvas")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(16.0)
            .center()
            .fill(well_bg)
            .child(
                col()
                    .key("lightbox-status")
                    .px(18.0)
                    .py(12.0)
                    .gap(4.0)
                    .items_center()
                    .radius(8.0)
                    .fill(panel_bg)
                    .border(1.0, border)
                    .child(
                        text("Loading image…")
                            .font(ui_text_style(12.5, true))
                            .color(fg),
                    )
                    .child(
                        text(filename)
                            .font(ui_text_style(10.5, false).mono())
                            .color(secondary_fg)
                            .truncate(),
                    ),
            )
    } else {
        let ready_img = full_img.as_ref().expect("ready lightbox image");
        let surface_label = if lb.alt.trim().is_empty() {
            filename.clone()
        } else {
            lb.alt.trim().to_owned()
        };
        let img_outline = if theme.is_dark_theme {
            Color::srgba_u8(255, 255, 255, 44)
        } else {
            Color::srgba_u8(0, 0, 0, 32)
        };
        el()
            .key("image-lightbox-canvas")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .clip_rounded(0.0)
            .padding(16.0)
            .center()
            .fill(well_bg)
            .child(
                el()
                    .key("image-lightbox-surface")
                    .label(surface_label)
                    .w(render_w)
                    .h(render_h)
                    .radius(4.0)
                    .border(1.0, img_outline)
                    .clip_rounded(4.0)
                    .pixels_fit(ready_img.pixels(), SurfaceFit::Fit),
            )
    };

    let accent_ink = contrast_ink(accent);
    let footer_btn = |key: &str, label: &str, a11y: &str, active: bool| {
        el()
            .key(key)
            .role("button")
            .label(a11y)
            .shrink_by(0.0)
            .h(24.0)
            .min_w(26.0)
            .px(8.0)
            .center()
            .radius(5.0)
            .fill(if active { accent } else { pill_bg })
            .border(1.0, if active { accent } else { pill_border })
            .hover(if active {
                accent.brightness(1.06)
            } else {
                accent.alpha(0.18)
            })
            .cursor(Cursor::Pointer)
            .child(
                text(label)
                    .font(ui_text_style(11.0, true).mono())
                    .color(if active { accent_ink } else { fg }),
            )
    };

    let pct = (effective_zoom * 100.0).round() as u32;
    let zoom_label = match zoom {
        LightboxZoom::Fit if pct == 100 => "1:1 · Fit (0)".to_owned(),
        LightboxZoom::Fit => format!("Fit {pct}% · 1:1 (0)"),
        LightboxZoom::Scale(_) if pct == 100 => "1:1 (0)".to_owned(),
        LightboxZoom::Scale(_) => format!("{pct}% · Fit (0)"),
    };
    let zoom_controls = row()
        .key("lightbox-zoom-controls")
        .gap(4.0)
        .shrink_by(0.0)
        .items_center()
        .child(
            footer_btn("lightbox-zoom-out", "-", "Zoom out", false).on_press(
                move |s: &mut RustNotesApp| {
                    s.lightbox_zoom_out(effective_zoom);
                },
            ),
        )
        .child(
            footer_btn(
                "lightbox-zoom-mode",
                &zoom_label,
                "Toggle Fit and Actual 1:1 size",
                matches!(zoom, LightboxZoom::Scale(_)),
            )
            .on_press(|s: &mut RustNotesApp| {
                s.lightbox_toggle_fit_or_actual();
            }),
        )
        .child(
            footer_btn("lightbox-zoom-in", "+", "Zoom in", false).on_press(
                move |s: &mut RustNotesApp| {
                    s.lightbox_zoom_in(effective_zoom);
                },
            ),
        );

    let nav_controls = if let Some((idx, total)) = position.filter(|&(_, total)| total > 1) {
        row()
            .key("lightbox-nav-controls")
            .gap(6.0)
            .shrink_by(0.0)
            .items_center()
            .child(
                footer_btn("lightbox-prev", "Prev", "Previous image in note", false).on_press(
                    |s: &mut RustNotesApp| {
                        s.step_lightbox_image(-1);
                    },
                ),
            )
            .child(
                text(format!("{} / {}", idx + 1, total))
                    .font(ui_text_style(11.0, false).mono())
                    .color(secondary_fg),
            )
            .child(
                footer_btn("lightbox-next", "Next", "Next image in note", false).on_press(
                    |s: &mut RustNotesApp| {
                        s.step_lightbox_image(1);
                    },
                ),
            )
    } else {
        el().grow(1.0)
    };

    let footer = row()
        .key("lightbox-footer")
        .w_full()
        .h(footer_h)
        .shrink_by(0.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .justify_between()
        .child(zoom_controls)
        .child(nav_controls)
        .child(
            text("Esc to close")
                .font(ui_text_style(11.0, false))
                .color(secondary_fg)
                .shrink_by(0.0),
        );

    let panel = col()
        .key("image-lightbox-panel")
        .role("dialog")
        .label("Image preview")
        .w(panel_w)
        .h(panel_h)
        .radius(12.0)
        .fill(panel_bg)
        .border(1.0, border)
        .shadow(10.0, 28.0, Color::srgba_u8(0, 0, 0, 150))
        .clip_rounded(12.0)
        .no_window_drag()
        .on_press(|_: &mut RustNotesApp| {})
        .child(header)
        .child(el().w_full().h(1.0).fill(border))
        .child(canvas)
        .child(el().w_full().h(1.0).fill(border))
        .child(footer);

    el()
        .key("image-lightbox-backdrop")
        .label("Close modal")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .w_full()
        .h_full()
        .center()
        .fill(if theme.is_dark_theme {
            Color::srgba_u8(0, 0, 0, 218)
        } else {
            Color::srgba_u8(18, 16, 14, 175)
        })
        .backdrop_blur(4.0)
        .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.close_image_lightbox(tx);
        })
        .child(panel)
}

#[allow(clippy::too_many_arguments)]
fn view_image_nav_popover(
    entries: &[LightboxImage],
    is_secondary: bool,
    compact_inline: bool,
    images: &AppImageCache,
    theme: &ThemePalette,
    win_w: f32,
    win_h: f32,
    scale: f32,
) -> El {
    let pane_id = if is_secondary { "secondary" } else { "primary" };
    let scroll_scope = format!("pane-scroll-{pane_id}");
    let panel_bg = if theme.is_dark_theme {
        Color::srgb_u8(34, 38, 40)
    } else {
        hex_to_color(&theme.background)
    };
    let row_bg = if theme.is_dark_theme {
        Color::srgb_u8(44, 48, 52)
    } else {
        hex_to_color(&theme.background_fade)
    };
    let border = if theme.is_dark_theme {
        Color::srgba_u8(255, 255, 255, 42)
    } else {
        hex_to_color(&theme.type_hyper_light)
    };
    let fg = hex_to_color(&theme.type_main);
    let subtle = hex_to_color(&theme.type_subtle_plus);
    let accent = hex_to_color(&theme.accent2_main);
    let accent_ink = contrast_ink(accent);
    let warn = if theme.is_dark_theme {
        Color::srgb_u8(245, 183, 89)
    } else {
        Color::srgb_u8(154, 82, 0)
    };

    let pop_w = (win_w - 24.0).clamp(240.0, 340.0);
    let pop_max_h = (win_h - 96.0).clamp(150.0, 360.0);
    let pop_h = (44.0 + entries.len() as f32 * 40.0 + 14.0).clamp(112.0, pop_max_h);

    let header = row()
        .key("image-nav-header")
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(6.0)
        .items_center()
        .justify_between()
        .border_sides([0.0, 0.0, 1.0, 0.0], border)
        .child(
            text(format!("Images ({})", entries.len()))
                .font(ui_text_style(11.5, true))
                .color(fg),
        )
        .child(
            row()
                .gap(5.0)
                .items_center()
                .child(
                    el()
                        .key("image-nav-compact-toggle")
                        .role("button")
                        .label(if compact_inline {
                            "Switch to expanded inline image cards"
                        } else {
                            "Switch to compact inline image strips"
                        })
                        .shrink_by(0.0)
                        .h(24.0)
                        .px(8.0)
                        .center()
                        .radius(6.0)
                        .fill(if compact_inline { accent } else { row_bg })
                        .border(1.0, if compact_inline { accent } else { border })
                        .hover(if compact_inline {
                            accent.brightness(1.06)
                        } else {
                            accent.alpha(0.16)
                        })
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut RustNotesApp| {
                            s.compact_inline_images = !s.compact_inline_images;
                        })
                        .child(
                            text(if compact_inline { "Compact: On" } else { "Compact" })
                                .font(ui_text_style(10.5, true))
                                .color(if compact_inline { accent_ink } else { fg }),
                        ),
                )
                .child(
                    el()
                        .key("image-nav-close")
                        .role("button")
                        .label("Close image navigator")
                        .shrink_by(0.0)
                        .size(24.0, 24.0)
                        .center()
                        .radius(6.0)
                        .fill(row_bg)
                        .border(1.0, border)
                        .hover(accent.alpha(0.16))
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                            s.image_nav_open = false;
                            s.focus_active_editor(tx);
                        })
                        .child(text("×").font(ui_text_style(12.5, true)).color(fg)),
                ),
        );

    let mut list = col().key("image-nav-list").w_full().padding(6.0).gap(4.0);
    for (idx, entry) in entries.iter().enumerate() {
        let exists = entry.path.exists();
        let decoded = exists.then(|| images.get_or_load(&entry.path, scale));
        let thumb = if let Some(img) = decoded.as_ref().filter(|i| i.intrinsic_size().is_some()) {
            el()
                .size(34.0, 24.0)
                .shrink_by(0.0)
                .radius(4.0)
                .border(1.0, border)
                .clip_rounded(4.0)
                .pixels_fit(img.pixels(), SurfaceFit::Fit)
        } else {
            el()
                .size(34.0, 24.0)
                .shrink_by(0.0)
                .radius(4.0)
                .center()
                .fill(if exists { row_bg } else { warn.alpha(0.18) })
                .border(1.0, if exists { border } else { warn.alpha(0.55) })
                .child(
                    text(if exists { "…" } else { "!" })
                        .font(ui_text_style(10.5, true))
                        .color(if exists { subtle } else { warn }),
                )
        };

        let target_widget_key = format!("img-widget-{pane_id}-{idx}");
        let scope_for_jump = scroll_scope.clone();
        let entry_for_lb = entry.clone();
        let label = format!("{}. {}", idx + 1, entry.alt);

        list = list.child(
            row()
                .key(format!("image-nav-item-{idx}"))
                .w_full()
                .px(6.0)
                .py(4.0)
                .gap(6.0)
                .items_center()
                .justify_between()
                .radius(6.0)
                .fill(row_bg)
                .hover(accent.alpha(0.14))
                .child(
                    row()
                        .key(format!("image-nav-jump-{idx}"))
                        .role("button")
                        .label(format!("Jump to {label}"))
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(8.0)
                        .items_center()
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                            s.image_nav_open = false;
                            tx.scroll_into_view_in(
                                scope_for_jump.clone(),
                                target_widget_key.clone(),
                            );
                        })
                        .child(thumb)
                        .child(
                            text(label)
                                .font(ui_text_style(11.0, false))
                                .color(fg)
                                .truncate()
                                .shrink(),
                        ),
                )
                .child(
                    el()
                        .key(format!("image-nav-open-{idx}"))
                        .role("button")
                        .label(format!("Inspect image {}", idx + 1))
                        .shrink_by(0.0)
                        .h(24.0)
                        .px(7.0)
                        .center()
                        .radius(5.0)
                        .fill(panel_bg)
                        .border(1.0, border)
                        .hover(accent.alpha(0.2))
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut RustNotesApp| {
                            s.image_nav_open = false;
                            s.open_image_lightbox(entry_for_lb.clone());
                        })
                        .child(text("Open").font(ui_text_style(10.5, true)).color(accent)),
                ),
        );
    }

    let (sb_thumb, sb_track) = scrollbar_colors_for_theme(theme);
    let list_scroll = with_vertical_scrollbar(
        "image-nav-scroll",
        col()
            .key("image-nav-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .pr(8.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(list),
        sb_thumb,
        sb_track,
        10.0,
    );

    let panel = col()
        .key("image-nav-popover")
        .role("dialog")
        .label("Note images navigator")
        .pin(Some(12.0), None, None, Some(44.0))
        .w(pop_w)
        .h(pop_h)
        .radius(10.0)
        .fill(panel_bg)
        .border(1.0, border)
        .shadow(8.0, 24.0, Color::srgba_u8(0, 0, 0, 120))
        .clip_rounded(10.0)
        .no_window_drag()
        .on_press(|_: &mut RustNotesApp| {})
        .child(header)
        .child(list_scroll);

    el()
        .key("image-nav-backdrop")
        .label("Dismiss image navigator")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .w_full()
        .h_full()
        .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
            s.image_nav_open = false;
            s.focus_active_editor(tx);
        })
        .child(panel)
}

/// Apply named Rune headless snapshot scenes (`--scene bullets`, `--scene math`, etc.).
pub fn scene_bullets(s: &mut RustNotesApp) {
    s.settings.color_mode = ColorMode::System;
    s.settings.dark_theme = "Shadow Moss".into();
    s.settings.light_theme = "Paper Cream".into();
    let sample = "Lesly\n- I would consider her one of the strongest engineers on the team\n- A little power play during design review\n- She is really strong on security and curiosity. I would hire her again in a heartbeat.";
    let id = s.ephemeral[0].id.clone();
    s.persist_note_by_id(&id, sample);
    s.sync_panes_to_notes();
}

pub fn scene_math(s: &mut RustNotesApp) {
    s.settings.color_mode = ColorMode::System;
    s.settings.dark_theme = "Shadow Moss".into();
    s.settings.light_theme = "Paper Cream".into();
    let sample = "math: Trip Budget\nflights: $420\nhotel: $185 * 3 =\nflights + hotel =\n100 + 15% =\n10 miles in km =";
    let id = s.ephemeral[0].id.clone();
    s.persist_note_by_id(&id, sample);
    s.sync_panes_to_notes();
}

/// Native application menu items (installed in the macOS "RustNotes" app menu).
pub fn native_menu_items() -> Vec<MenuItem<RustNotesApp>> {
    let mut insert_image = MenuItem::new("Insert Image…", |s: &mut RustNotesApp, tx: &mut Tx| {
        s.pick_images_to_insert(tx);
    })
    .id("insert-image");
    if let Ok(shortcut) = "mod+shift+i".parse::<Shortcut>() {
        insert_image = insert_image.key_equivalent(shortcut);
    }

    let sync_now = MenuItem::new("Sync Notes Now", |s: &mut RustNotesApp, _tx: &mut Tx| {
        if !s.settings.privacy_allow_sync || s.settings.sync_server_url.is_empty() {
            s.open_settings_tab(SettingsTab::Sync);
        } else {
            s.start_sync(true);
        }
    })
    .id("sync-now");

    let check_updates = MenuItem::new("Check for Updates…", |s: &mut RustNotesApp, _tx: &mut Tx| {
        s.open_settings_tab(SettingsTab::General);
        s.start_update_check(true);
    })
    .id("check-for-updates");

    let mut settings = MenuItem::new("Settings…", |s: &mut RustNotesApp, _tx: &mut Tx| {
        s.open_settings();
    })
    .id("settings");
    if let Ok(shortcut) = "mod+comma".parse::<Shortcut>() {
        settings = settings.key_equivalent(shortcut);
    }
    vec![
        MenuItem::separator(),
        insert_image,
        sync_now,
        check_updates,
        settings,
    ]
}

pub fn scene_image(s: &mut RustNotesApp) {
    s.settings.color_mode = ColorMode::System;
    s.settings.dark_theme = "Shadow Moss".into();
    s.settings.light_theme = "Paper Cream".into();
    // Create a crisp synthetic screenshot fixture image inside data_dir/images/
    let w = 360u32;
    let h = 200u32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let is_header = y < 28;
            let is_card = x > 24 && x < w - 24 && y > 44 && y < h - 24;
            let is_bar = x > 42 && x < 240 && y > 68 && y < 86;
            let is_bar2 = x > 42 && x < 190 && y > 98 && y < 112;
            let is_accent = x > 42 && x < 124 && y > 130 && y < 156;
            let (r, g, b) = if is_header {
                (44, 52, 56)
            } else if is_accent {
                (92, 168, 132)
            } else if is_bar {
                (212, 222, 226)
            } else if is_bar2 {
                (148, 162, 168)
            } else if is_card {
                (54, 62, 66)
            } else {
                (34, 40, 44)
            };
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }
    let png = encode_rgba_to_png(w, h, &rgba);
    if let Ok(rel) = save_image_bytes(&s.data_dir, &png, "png") {
        let sample = format!(
            "# UI Review Screenshot\nCaptured the updated dashboard layout:\n![Dashboard screenshot]({rel})\nLooks crisp — let's ship this after QA."
        );
        let id = s.ephemeral[0].id.clone();
        s.persist_note_by_id(&id, &sample);
        s.sync_panes_to_notes();
        if let Some(resolved) = crate::storage::resolve_image_path(&s.data_dir, &rel) {
            let decoded = s.images.get_or_load(&resolved, 2.0);
            let _ = decoded.wait();
        }
    }
}

pub fn scene_settings(s: &mut RustNotesApp) {
    scene_bullets(s);
    s.fonts.ensure_system_fonts_loaded();
    s.settings_ui.open = true;
}

pub fn scene_search(s: &mut RustNotesApp) {
    scene_bullets(s);
    s.search_pane.open_pane(false);
}

pub fn scene_void(s: &mut RustNotesApp) {
    scene_bullets(s);
    s.void_modal.open = true;
}

pub fn open_external_url(url: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}

pub fn seed_demo_notes_if_fresh(store: &NoteStore) {
    let Ok(existing) = store.list_ephemeral() else {
        return;
    };
    if existing.len() != 1 || !existing[0].is_empty() {
        return;
    }
    let demos = [
        "math: Trip Budget\nflights: $420\nhotel: $185 * 3 =\nflights + hotel =\n100 + 15% =\n10 miles in km =",
        "list: Weekend Errands\n[] Pick up espresso beans\n[x] Return library book\n- Pack camera charger\n- Confirm dinner reservation",
        "sum: Q1 Expenses\nCoffee 14.50\nNotebook 22\nTransit 48.75",
        "code: rs\nfn greet(name: &str) -> String {\n    format!(\"Hello, {name}!\")\n}",
        "# Welcome to RustNotes\nType **bold**, *italic*, or `inline code`.\n- Bullet points render as round dots\n- Press Cmd+] at the end of a non-empty page to start a new note\n- Press Cmd+F to search or Cmd+, for Settings",
    ];
    let _ = store.update_note_content(&existing[0].id, demos[4]);
    for body in &demos[..4] {
        let _ = store.create_ephemeral(body);
    }
}

/// Valid deflate-compressed RGBA PNG encoder (used for clipboard images and OCR).
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    use std::io::Write as _;

    let stride = (width as usize).saturating_mul(4);
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut filtered_row = vec![0u8; stride + 1];
    filtered_row[0] = 1; // PNG Sub filter (horizontal pixel delta)

    for y in 0..(height as usize) {
        let start = y * stride;
        let end = (start + stride).min(rgba.len());
        let avail = end.saturating_sub(start);
        let src = if avail > 0 { &rgba[start..end] } else { &[] };

        for x in 0..stride {
            let cur = if x < avail { src[x] } else { 0 };
            let left = if x >= 4 && x - 4 < avail {
                src[x - 4]
            } else {
                0
            };
            filtered_row[x + 1] = cur.wrapping_sub(left);
        }
        let _ = encoder.write_all(&filtered_row);
    }

    let zlib_data = encoder.finish().unwrap_or_default();
    let mut out = Vec::with_capacity(zlib_data.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8);
    ihdr.push(6);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    write_png_chunk(&mut out, b"IHDR", &ihdr);
    write_png_chunk(&mut out, b"IDAT", &zlib_data);
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc = flate2::Crc::new();
    crc.update(chunk_type);
    crc.update(data);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::NewNoteAfter;
    use chrono::Duration as ChronoDuration;
    use rune::{App, AppSpec, Env, Mods, Runtime};

    fn test_app() -> RustNotesApp {
        let dir = std::env::temp_dir().join(format!("rustnotes-app-test-{}", uuid::Uuid::new_v4()));
        let store = NoteStore::open_in_memory().unwrap();
        RustNotesApp::from_store(
            store,
            AppLaunchConfig {
                data_dir: dir,
                custom_data_dir: None,
                demo: false,
                debug: false,
                auto_update_check: false,
                exit_after_ms: None,
                ipc_rx: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn navigation_creates_past_newest_and_cleans_empty_ephemeral_notes() {
        let mut app = test_app();
        let first_id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&first_id, "First note");

        app.step_newer_or_create();
        assert_eq!(app.ephemeral.len(), 2);
        assert_eq!(app.ephemeral_idx, 0);
        assert!(app.ephemeral[0].is_empty());

        app.step_older_or_create();
        assert_eq!(app.ephemeral.len(), 1);
        assert_eq!(app.ephemeral_idx, 0);
        assert_eq!(app.ephemeral[0].content, "First note");
    }

    #[test]
    fn cmd_close_bracket_at_end_with_text_starts_new_note() {
        let mut app = test_app();
        // Empty page at end: Cmd+] should NOT create a duplicate empty note
        assert!(app.ephemeral[0].is_empty());
        app.step_older_or_create();
        assert_eq!(app.ephemeral.len(), 1);
        assert_eq!(app.ephemeral_idx, 0);

        // Add text to the last page, then Cmd+] starts a new note at the end
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "Page one content");
        app.step_older_or_create();
        assert_eq!(app.ephemeral.len(), 2);
        assert_eq!(app.ephemeral_idx, 1);
        assert!(app.ephemeral[1].is_empty());

        // Pressing Cmd+] again on the new empty page does not create another blank note
        app.step_older_or_create();
        assert_eq!(app.ephemeral.len(), 2);
        assert_eq!(app.ephemeral_idx, 1);

        // Pressing Cmd+[ returns to Page one and cleans up the empty note at end
        app.step_newer_or_create();
        assert_eq!(app.ephemeral.len(), 1);
        assert_eq!(app.ephemeral_idx, 0);
        assert_eq!(app.ephemeral[0].content, "Page one content");
    }

    #[test]
    fn headless_rune_runtime_dispatches_cmd_close_bracket_and_renders_bullets() {
        let mut app = test_app();
        scene_bullets(&mut app);

        let spec = AppSpec {
            fonts: crate::ui::fonts::APP_FONTS,
            families: crate::ui::fonts::APP_FAMILIES,
            poll: Some(poll),
            ..AppSpec::without_init("RustNotes", (480.0, 560.0), view)
        };
        let mut rt = App::new(spec)
            .with_state(app)
            .on_key_capture(on_key_capture)
            .on_modifiers(on_modifiers)
            .headless_runtime((480.0, 560.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.0);

        assert_eq!(rt.state.ephemeral.len(), 1);
        assert_eq!(rt.state.primary_pane.edit.blocks()[1], rune::Block::Bullet(0));

        // Send Cmd+] while on the last page with text -> spawns a new blank note!
        rt.key(KeyEvent {
            key: Key::Command(']'),
            mods: Mods::CMD,
        });
        rt.frame(1.0 / 60.0);

        assert_eq!(rt.state.ephemeral.len(), 2);
        assert_eq!(rt.state.ephemeral_idx, 1);
        assert!(rt.state.ephemeral[1].is_empty());
    }

    #[test]
    fn focus_loss_creates_new_note_when_threshold_elapsed() {
        let mut app = test_app();
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "Existing note");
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

    #[test]
    fn runtime_direct_construct_sanity() {
        let app = test_app();
        let mut rt = Runtime::new(app, view, (480.0, 560.0), Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        assert!(rt.find("top-btn-search").is_some());
    }

    #[test]
    fn top_chrome_clears_macos_traffic_lights_and_stays_inside_window() {
        let app = test_app();
        let spec = AppSpec {
            fonts: crate::ui::fonts::APP_FONTS,
            families: crate::ui::fonts::APP_FAMILIES,
            poll: Some(poll),
            ..AppSpec::without_init("RustNotes", (480.0, 560.0), view)
        };
        let mut rt = App::new(spec)
            .with_state(app)
            .titlebar(rune::Titlebar::new(36.0))
            .headless_runtime((480.0, 560.0), Env { system_dark: true, scale: 2.0 });
        rt.set_titlebar_inset(76.0);
        rt.frame(0.0);

        let elems = rt.elements();
        let notes = elems
            .iter()
            .find(|e| e.key.as_deref() == Some("top-btn-space"))
            .expect("top-btn-space mounted");
        let pin = elems
            .iter()
            .find(|e| e.key.as_deref() == Some("top-btn-pin"))
            .expect("top-btn-pin mounted");

        assert!(
            notes.rect[0] >= 84.0,
            "Notes button x={} must clear traffic lights (76pt)",
            notes.rect[0]
        );
        assert!(
            pin.rect[0] + pin.rect[2] <= 480.0,
            "Pin button right edge {} must fit inside 480pt window",
            pin.rect[0] + pin.rect[2]
        );
    }

    fn test_runtime(app: RustNotesApp) -> Runtime<RustNotesApp> {
        let spec = AppSpec {
            fonts: crate::ui::fonts::APP_FONTS,
            families: crate::ui::fonts::APP_FAMILIES,
            poll: Some(poll),
            ..AppSpec::without_init("RustNotes", (480.0, 560.0), view)
        };
        let mut rt = App::new(spec)
            .with_state(app)
            .on_key_capture(on_key_capture)
            .on_modifiers(on_modifiers)
            .headless_runtime((480.0, 560.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.0);
        rt
    }

    fn primary_click_at(rt: &mut Runtime<RustNotesApp>, x: f32, y: f32) {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    }

    fn secondary_click_at(rt: &mut Runtime<RustNotesApp>, x: f32, y: f32) {
        rt.pointer_move(x, y);
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(1.0 / 60.0);
    }

    fn element_info(rt: &Runtime<RustNotesApp>, key: &str) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("expected mounted element {key:?}"))
    }

    #[test]
    fn export_popup_dismisses_on_outside_clicks_button_toggle_blur_and_shortcuts() {
        let mut rt = test_runtime(test_app());

        // Opens on clicking bot-btn-export
        rt.click("bot-btn-export");
        assert!(rt.state.export_menu_open);
        let backdrop = element_info(&rt, "export-popup-backdrop");
        let menu = element_info(&rt, "export-popup-menu");
        assert_eq!(backdrop.role, "group");
        assert!(!backdrop.focusable);
        assert_eq!(menu.role, "group");
        assert!(!menu.focusable);

        // Stays open on primary and secondary clicks on menu padding and divider
        let menu_rect = menu.rect;
        let zip_rect = element_info(&rt, "exp-m-zip").rect;
        let ocr_rect = element_info(&rt, "exp-m-ocr").rect;
        let pad_pt = (menu_rect[0] + 2.0, menu_rect[1] + 2.0);
        let divider_pt = (
            menu_rect[0] + menu_rect[2] * 0.5,
            (zip_rect[1] + zip_rect[3] + ocr_rect[1]) * 0.5,
        );

        primary_click_at(&mut rt, pad_pt.0, pad_pt.1);
        assert!(rt.state.export_menu_open, "primary click on menu padding must keep menu open");
        assert!(rt.find("export-popup-menu").is_some());

        secondary_click_at(&mut rt, pad_pt.0, pad_pt.1);
        assert!(rt.state.export_menu_open, "secondary click on menu padding must keep menu open");
        assert!(rt.find("export-popup-menu").is_some());

        primary_click_at(&mut rt, divider_pt.0, divider_pt.1);
        assert!(rt.state.export_menu_open, "primary click on divider must keep menu open");

        secondary_click_at(&mut rt, divider_pt.0, divider_pt.1);
        assert!(rt.state.export_menu_open, "secondary click on divider must keep menu open");

        // Closes on primary click outside
        primary_click_at(&mut rt, 120.0, 140.0);
        assert!(!rt.state.export_menu_open);
        assert!(rt.find("export-popup-menu").is_none());

        // Closes on secondary (right) click outside
        rt.click("bot-btn-export");
        assert!(rt.state.export_menu_open);
        secondary_click_at(&mut rt, 120.0, 140.0);
        assert!(!rt.state.export_menu_open);
        assert!(rt.find("export-popup-menu").is_none());

        // Closes when clicking bot-btn-export again while open (does not reopen)
        rt.click("bot-btn-export");
        assert!(rt.state.export_menu_open);
        rt.click("bot-btn-export");
        assert!(!rt.state.export_menu_open);
        assert!(rt.find("export-popup-menu").is_none());

        // Closes on window blur
        rt.click("bot-btn-export");
        assert!(rt.state.export_menu_open);
        rt.window_focus(false);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.export_menu_open);
        assert!(rt.find("export-popup-menu").is_none());
        rt.window_focus(true);
        rt.frame(1.0 / 60.0);

        // Closes when opening Find bar via Cmd+Shift+F
        rt.click("bot-btn-export");
        assert!(rt.state.export_menu_open);
        rt.key(KeyEvent {
            key: Key::Command('f'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.find_bar.open);
        assert!(!rt.state.export_menu_open);
        assert!(rt.find("export-popup-menu").is_none());

        // Closes Find bar, then verifies Cmd+F (Search), Cmd+D (Delete), and Cmd+, (Settings)
        rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.find_bar.open);

        rt.click("bot-btn-export");
        assert!(rt.state.export_menu_open);
        rt.key(KeyEvent { key: Key::Command('f'), mods: Mods::CMD });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.search_pane.open);
        assert!(!rt.state.export_menu_open);
        rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
        rt.frame(1.0 / 60.0);

        rt.click("bot-btn-export");
        assert!(rt.state.export_menu_open);
        rt.key(KeyEvent { key: Key::Command('d'), mods: Mods::CMD });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.confirm_delete_id.is_some());
        assert!(!rt.state.export_menu_open);
        rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
        rt.frame(1.0 / 60.0);

        rt.click("bot-btn-export");
        assert!(rt.state.export_menu_open);
        rt.key(KeyEvent { key: Key::Command(','), mods: Mods::CMD });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.settings_ui.open);
        assert!(!rt.state.export_menu_open);
    }

    #[test]
    fn editor_slash_popover_stays_open_on_padding_and_closes_on_outside_click_or_blur() {
        let mut rt = test_runtime(test_app());

        // Typing '/' on line 0 opens the slash keyword popover
        rt.click(PRIMARY_EDITOR_KEY);
        rt.key(KeyEvent {
            key: Key::Text("/".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.primary_pane.slash_menu_open);
        let backdrop = element_info(&rt, "editor-popover-backdrop-primary");
        let pop = element_info(&rt, "slash-pop-primary");
        assert_eq!(backdrop.role, "group");
        assert!(!backdrop.focusable);
        assert_eq!(pop.role, "group");
        assert!(!pop.focusable);

        // Primary and secondary clicks on popover padding keep it open
        let pop_rect = pop.rect;
        let pad_pt = (pop_rect[0] + 2.0, pop_rect[1] + 2.0);

        primary_click_at(&mut rt, pad_pt.0, pad_pt.1);
        assert!(rt.state.primary_pane.slash_menu_open, "primary click on slash popover padding must keep it open");
        assert!(rt.find("slash-pop-primary").is_some());

        secondary_click_at(&mut rt, pad_pt.0, pad_pt.1);
        assert!(rt.state.primary_pane.slash_menu_open, "secondary click on slash popover padding must keep it open");
        assert!(rt.find("slash-pop-primary").is_some());

        // Clicking outside in the pane closes the popover
        let outside_pt = (pop_rect[0] + pop_rect[2] + 40.0, pop_rect[1] + 40.0);
        primary_click_at(&mut rt, outside_pt.0, outside_pt.1);
        assert!(!rt.state.primary_pane.slash_menu_open);
        assert!(rt.find("slash-pop-primary").is_none());

        // Reopen by typing '/' again and verify secondary click outside dismisses it
        rt.click(PRIMARY_EDITOR_KEY);
        rt.key(KeyEvent { key: Key::Backspace, mods: Mods::default() });
        rt.key(KeyEvent { key: Key::Text("/".into()), mods: Mods::default() });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.primary_pane.slash_menu_open);
        assert!(rt.find("slash-pop-primary").is_some());
        secondary_click_at(&mut rt, outside_pt.0, outside_pt.1);
        assert!(!rt.state.primary_pane.slash_menu_open);
        assert!(rt.find("slash-pop-primary").is_none());

        // Reopen and verify window blur dismisses it
        rt.click(PRIMARY_EDITOR_KEY);
        rt.key(KeyEvent { key: Key::Backspace, mods: Mods::default() });
        rt.key(KeyEvent { key: Key::Text("/".into()), mods: Mods::default() });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.primary_pane.slash_menu_open);
        assert!(rt.find("slash-pop-primary").is_some());
        rt.window_focus(false);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.primary_pane.slash_menu_open);
        assert!(rt.find("slash-pop-primary").is_none());
    }

    #[test]
    fn shortcuts_chain_bold_italic_inline_code_and_link_preserving_selection() {
        let mut app = test_app();
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "say hello world");
        app.sync_panes_to_notes();
        let mut rt = test_runtime(app);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.update(|s, _| {
            s.primary_pane.edit.set_selection(4, 9);
            s.primary_pane.sync_cursor_tracking();
        });
        rt.frame(1.0 / 60.0);

        // Cmd+B then Cmd+I on selected "hello" -> "***hello***"
        rt.key(KeyEvent { key: Key::Command('b'), mods: Mods::CMD });
        rt.frame(2.0 / 60.0);
        assert_eq!(rt.state.ephemeral[0].content, "say **hello** world");
        assert_eq!(rt.state.primary_pane.edit.selected(), "hello");

        rt.key(KeyEvent { key: Key::Command('i'), mods: Mods::CMD });
        rt.frame(3.0 / 60.0);
        assert_eq!(rt.state.ephemeral[0].content, "say ***hello*** world");
        assert_eq!(rt.state.primary_pane.edit.selected(), "hello");

        // Reset to "hello" selected -> Cmd+E wraps inline code
        rt.update(|s, _| {
            s.apply_pane_content_edit_with_selection(false, "hello".into(), (0, 5));
        });
        rt.frame(4.0 / 60.0);
        rt.key(KeyEvent { key: Key::Command('e'), mods: Mods::CMD });
        rt.frame(5.0 / 60.0);
        assert_eq!(rt.state.ephemeral[0].content, "`hello`");
        assert_eq!(rt.state.primary_pane.edit.selected(), "hello");

        // Reset to "hello" selected -> Cmd+K inserts "[hello](url)" with "url" selected
        rt.update(|s, _| {
            s.apply_pane_content_edit_with_selection(false, "hello".into(), (0, 5));
        });
        rt.frame(6.0 / 60.0);
        rt.key(KeyEvent { key: Key::Command('k'), mods: Mods::CMD });
        rt.frame(7.0 / 60.0);
        assert_eq!(rt.state.ephemeral[0].content, "[hello](url)");
        assert_eq!(rt.state.primary_pane.edit.selected(), "url");
    }

    #[test]
    fn multiline_comment_toggle_and_single_line_heading_preserve_selection_and_column() {
        let mut app = test_app();
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "alpha\nbeta\ngamma");
        app.sync_panes_to_notes();
        let mut rt = test_runtime(app);
        rt.click(PRIMARY_EDITOR_KEY);

        // Select across lines 0 and 1 ("alpha\nbeta") and toggle comments twice
        rt.update(|s, _| {
            s.primary_pane.edit.set_selection(0, 10);
            s.primary_pane.sync_cursor_tracking();
        });
        rt.frame(1.0 / 60.0);

        rt.key(KeyEvent { key: Key::Command('/'), mods: Mods::CMD });
        rt.frame(2.0 / 60.0);
        assert_eq!(rt.state.ephemeral[0].content, "// alpha\n// beta\ngamma");
        assert_eq!(rt.state.primary_pane.edit.selected(), "// alpha\n// beta");

        rt.key(KeyEvent { key: Key::Command('/'), mods: Mods::CMD });
        rt.frame(3.0 / 60.0);
        assert_eq!(rt.state.ephemeral[0].content, "alpha\nbeta\ngamma");
        assert_eq!(rt.state.primary_pane.edit.selected(), "alpha\nbeta");

        // Single-line Cmd+Shift+H preserves column offset ("al|pha" -> "# al|pha")
        rt.update(|s, _| {
            s.primary_pane.edit.set_caret(2);
            s.primary_pane.sync_cursor_tracking();
        });
        rt.frame(4.0 / 60.0);

        rt.key(KeyEvent {
            key: Key::Command('h'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(5.0 / 60.0);
        assert_eq!(rt.state.ephemeral[0].content, "# alpha\nbeta\ngamma");
        assert_eq!(rt.state.primary_pane.edit.focus, 4);
    }

    #[test]
    fn headless_rune_runtime_renders_rich_markdown_note_without_panics_or_a11y_warnings() {
        let mut app = test_app();
        let id = app.ephemeral[0].id.clone();
        let rich = concat!(
            "# Heading One\n",
            "## Heading Two\n",
            "> A thoughtful **blockquote** with `code`\n",
            "Regular **bold**, *italic*, ~~strike~~, and [Docs](https://example.com/guide)\n",
            "- Dash bullet\n",
            "* Star bullet\n",
            "  + Nested plus\n",
            "---\n",
            "```rs\n",
            "/* multiline\n",
            "   comment */\n",
            "let x = 42;\n",
            "```\n",
            "Bare https://antinote.io/user-manual/guide"
        );
        app.persist_note_by_id(&id, rich);
        app.sync_panes_to_notes();

        let mut rt = test_runtime(app);
        rt.enable_key_warnings();
        rt.frame(1.0 / 60.0);

        assert!(rt.state.primary_pane.cached_parse.is_some());
        let blocks = rt.state.primary_pane.edit.blocks();
        assert_eq!(blocks[2], rune::Block::Quote);
        assert_eq!(blocks[4], rune::Block::Bullet(0));
        assert_eq!(blocks[5], rune::Block::Bullet(0));
        assert_eq!(blocks[6], rune::Block::Bullet(1));
        assert_eq!(blocks[8], rune::Block::Code);
        assert_eq!(blocks[9], rune::Block::Code);

        // Move caret across constructs to exercise live-preview conceal/reveal transitions
        for offset in [0, 20, 60, 120, rich.len()] {
            rt.update(move |s, _| {
                s.primary_pane.edit.set_caret(offset);
                s.primary_pane.sync_cursor_tracking();
            });
            rt.frame(2.0 / 60.0);
        }

        let tree = rt.accessibility_json();
        assert!(!tree.is_null(), "a11y tree must build cleanly");
        assert!(
            rt.key_warnings().is_none_or(|w| w.is_empty()),
            "expected zero key warnings: {:?}",
            rt.key_warnings()
        );
        assert!(
            rt.live_only_warnings().is_empty(),
            "expected zero live_only warnings: {:?}",
            rt.live_only_warnings()
        );
        assert!(
            rt.portal_warnings().is_empty(),
            "expected zero portal warnings: {:?}",
            rt.portal_warnings()
        );
    }

    #[test]
    fn holding_cmd_over_links_shows_pointer_cursor_and_cmd_click_opens_once() {
        let mut app = test_app();
        let id = app.ephemeral[0].id.clone();
        let url = "https://x.com/poteto/status/2128595523787431957";
        let md_url = "https://example.com/guide";
        let content = format!("Plain line\nFrom this post {url}\n- See [Docs]({md_url})");
        app.persist_note_by_id(&id, &content);
        app.primary_pane.pending_cursor_placement = Some(CursorPlacement::Start);
        app.sync_panes_to_notes();

        let mut rt = test_runtime(app);
        rt.frame(1.0 / 60.0);

        let (lx, ly) = rt.find(url).expect("bare URL link must be findable");
        let (mx, my) = rt.find(md_url).expect("markdown link must be findable");

        // Plain hover over bare URL keeps I-beam text cursor
        rt.pointer_move(lx, ly);
        rt.frame(2.0 / 60.0);
        assert_eq!(rt.cursor(), Cursor::Text);

        // Holding Cmd while stationary over the URL immediately switches to Pointer cursor
        rt.physical_input(rune::PhysicalInput::Modifiers(Mods::CMD));
        rt.frame(3.0 / 60.0);
        assert!(rt.state.cmd_held);
        assert_eq!(rt.cursor(), Cursor::Pointer);

        // Moving to plain text on the first line returns to I-beam even while Cmd is held
        rt.pointer_move(50.0, 52.0);
        rt.frame(4.0 / 60.0);
        assert_eq!(rt.cursor(), Cursor::Text);

        // Moving onto a concealed markdown link after a bullet also shows Pointer while Cmd is held
        rt.pointer_move(mx, my);
        rt.frame(5.0 / 60.0);
        assert_eq!(rt.cursor(), Cursor::Pointer);

        // Cmd+Click on markdown link opens URL exactly once and leaves caret at 0
        rt.pointer_down(mx, my);
        rt.frame(6.0 / 60.0);
        rt.pointer_up(mx, my);
        rt.frame(7.0 / 60.0);
        assert_eq!(rt.take_url_requests(), vec![md_url.to_owned()]);
        assert_eq!(rt.state.primary_pane.edit.focus, 0);

        // Cmd+Click on shortened bare URL opens full URL once
        rt.pointer_move(lx, ly);
        rt.frame(8.0 / 60.0);
        assert_eq!(rt.cursor(), Cursor::Pointer);
        rt.pointer_down(lx, ly);
        rt.frame(9.0 / 60.0);
        rt.pointer_up(lx, ly);
        rt.frame(10.0 / 60.0);
        assert_eq!(rt.take_url_requests(), vec![url.to_owned()]);

        // Releasing Cmd immediately reverts cursor back to I-beam
        rt.physical_input(rune::PhysicalInput::Modifiers(Mods::default()));
        rt.frame(11.0 / 60.0);
        assert!(!rt.state.cmd_held);
        assert_eq!(rt.cursor(), Cursor::Text);

        // Plain click does not open the URL
        rt.pointer_down(lx, ly);
        rt.frame(12.0 / 60.0);
        rt.pointer_up(lx, ly);
        rt.frame(13.0 / 60.0);
        assert!(rt.take_url_requests().is_empty());
    }

    #[test]
    fn native_app_menu_includes_settings_item_and_opens_settings() {
        let items = native_menu_items();
        assert_eq!(items.len(), 5);
        assert!(items[0].is_separator());
        assert_eq!(items[0].location(), &rune::MenuLocation::App);

        let insert_img_item = items
            .iter()
            .find(|i| i.item_id() == "insert-image")
            .expect("Insert Image menu item missing");
        assert_eq!(insert_img_item.location(), &rune::MenuLocation::App);
        assert_eq!(insert_img_item.title(), "Insert Image…");
        assert_eq!(
            insert_img_item.key_equivalent_shortcut(),
            Some(&"mod+shift+i".parse::<Shortcut>().unwrap())
        );

        let sync_item = items
            .iter()
            .find(|i| i.item_id() == "sync-now")
            .expect("Sync Notes Now menu item missing");
        assert_eq!(sync_item.location(), &rune::MenuLocation::App);
        assert_eq!(sync_item.title(), "Sync Notes Now");

        let check_item = items
            .iter()
            .find(|i| i.item_id() == "check-for-updates")
            .expect("Check for Updates menu item missing");
        assert_eq!(check_item.location(), &rune::MenuLocation::App);
        assert_eq!(check_item.title(), "Check for Updates…");

        let settings_item = items
            .iter()
            .find(|i| i.item_id() == "settings")
            .expect("Settings menu item missing");
        assert_eq!(settings_item.location(), &rune::MenuLocation::App);
        assert_eq!(settings_item.title(), "Settings…");
        assert_eq!(
            settings_item.key_equivalent_shortcut(),
            Some(&"mod+comma".parse::<Shortcut>().unwrap())
        );

        let mut rt = test_runtime(test_app());
        rt.state.export_menu_open = true;
        rt.state.timer_ui.fullscreen = true;
        assert!(!rt.state.settings_ui.open);

        rt.update(|s, tx| {
            assert!(settings_item.invoke(s, tx));
        });
        assert!(rt.state.settings_ui.open);
        assert!(!rt.state.export_menu_open);
        assert!(!rt.state.timer_ui.fullscreen);

        // Picking Settings again while already open keeps it open (macOS convention)
        rt.update(|s, tx| {
            assert!(settings_item.invoke(s, tx));
        });
        assert!(rt.state.settings_ui.open);
    }

    #[test]
    fn native_app_menu_check_for_updates_opens_general_and_checks_local_server() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let body = b"[]";
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(body);
            }
        });

        let items = native_menu_items();
        let check_item = items
            .iter()
            .find(|i| i.item_id() == "check-for-updates")
            .unwrap();

        let mut app = test_app();
        app.update_api_url = Some(format!("http://{addr}/releases"));
        let mut rt = test_runtime(app);

        rt.update(|s, tx| {
            assert!(check_item.invoke(s, tx));
        });
        assert!(rt.state.settings_ui.open);
        assert_eq!(rt.state.settings_ui.tab, SettingsTab::General);
        assert!(matches!(rt.state.update_state, UpdateState::Checking));

        srv.join().unwrap();

        let mut settled = false;
        for step in 0..40 {
            rt.frame(step as f64 * 0.05);
            if matches!(rt.state.update_state, UpdateState::UpToDate { .. }) {
                settled = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(settled, "expected update state to reach UpToDate");
    }

    #[test]
    fn update_available_surfaces_top_pill_and_renders_settings_updates_card() {
        let mut rt = test_runtime(test_app());
        rt.enable_key_warnings();
        rt.frame(0.0);

        let update = crate::integrations::AvailableUpdate {
            version: crate::integrations::SemVer::parse("0.2.0").unwrap(),
            tag_name: "v0.2.0".into(),
            release_name: "RustNotes v0.2.0".into(),
            html_url: "https://github.com/patrickbeam/rustnotes/releases/tag/v0.2.0".into(),
            notes_summary: "- In-app updater".into(),
            asset: crate::integrations::ReleaseAsset {
                name: "rustnotes-linux-x86_64.tar.gz".into(),
                download_url: "https://example.invalid/rustnotes-linux-x86_64.tar.gz".into(),
                api_url: None,
                size_bytes: 1024,
            },
            checksums_url: None,
            checksums_api_url: None,
        };

        rt.update(|s, tx| {
            assert!(s.apply_update_event(
                UpdateEvent::CheckCompleted {
                    manual: false,
                    result: Ok(UpdateCheckOutcome::Available(update.clone())),
                },
                1.0,
                tx,
            ));
        });
        rt.frame(1.0);
        assert!(matches!(rt.state.update_state, UpdateState::Available(_)));
        assert!(rt.find("top-btn-update").is_some());

        rt.click("top-btn-update");
        rt.frame(2.0);
        assert!(rt.state.settings_ui.open);
        assert_eq!(rt.state.settings_ui.tab, SettingsTab::General);
        assert!(rt.find("gen-updates").is_some());
        assert!(rt.find("upd-install").is_some());
        assert!(rt.find("upd-notes").is_some());
        assert!(rt.find("upd-recheck").is_some());
        assert!(rt.find("set-auto-update").is_some());

        rt.click("upd-notes");
        rt.frame(2.5);
        assert_eq!(
            rt.take_url_requests(),
            vec!["https://github.com/patrickbeam/rustnotes/releases/tag/v0.2.0".to_owned()]
        );

        let other_states = [
            UpdateState::Checking,
            UpdateState::Installing(update.clone()),
            UpdateState::UpToDate {
                checked_version: crate::integrations::SemVer::parse("0.1.0").unwrap(),
            },
            UpdateState::ReadyToRestart(crate::integrations::InstalledUpdate {
                version: update.version.clone(),
                target: InstallTarget::StandaloneBinary {
                    executable: PathBuf::from("/tmp/rustnotes"),
                },
            }),
            UpdateState::Failed {
                message: "offline".into(),
                release_url: RELEASES_PAGE_URL.to_owned(),
            },
        ];
        for (idx, next_state) in other_states.into_iter().enumerate() {
            rt.update(move |s, _| {
                s.update_state = next_state;
            });
            rt.frame(3.0 + idx as f64 * 0.1);
            assert!(rt.find("gen-updates").is_some());
        }
        assert!(rt.find("upd-release-page").is_some());

        rt.update(|s, _| {
            s.settings.privacy_allow_update_checks = true;
            s.open_settings_tab(SettingsTab::Privacy);
        });
        rt.frame(4.0);
        assert!(rt.find("priv-app-upd").is_some());
        rt.click("priv-kill-all");
        rt.frame(4.5);
        assert!(!rt.state.settings.privacy_allow_update_checks);
    }

    #[test]
    fn delete_button_confirm_modal_cancel_confirm_enter_and_last_note_replacement() {
        let mut app = test_app();
        let first_id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&first_id, "Alpha note");
        let second = app.store.create_ephemeral("Beta note").unwrap();
        let second_id = second.id.clone();
        app.reload_notes();

        let mut rt = test_runtime(app);
        rt.enable_key_warnings();
        assert_eq!(rt.state.ephemeral.len(), 2);
        assert_eq!(rt.state.current_ephemeral().id, second_id);

        rt.click("bot-btn-delete");
        rt.frame(0.1);
        assert_eq!(rt.state.confirm_delete_id, Some(second_id.clone()));
        assert!(rt.find("delete-confirm-panel").is_some());

        rt.key(KeyEvent {
            key: Key::Text("x".into()),
            mods: Mods::default(),
        });
        rt.frame(0.15);
        assert_eq!(rt.state.current_ephemeral().content, "Beta note");
        assert_eq!(rt.state.confirm_delete_id, Some(second_id.clone()));

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.2);
        assert!(rt.state.confirm_delete_id.is_none());
        assert!(rt.find("delete-confirm-panel").is_none());
        assert_eq!(rt.state.ephemeral.len(), 2);

        rt.click("bot-btn-delete");
        rt.frame(0.3);
        assert_eq!(rt.state.confirm_delete_id, Some(second_id.clone()));
        rt.click("del-cancel");
        rt.frame(0.4);
        assert!(rt.state.confirm_delete_id.is_none());
        assert_eq!(rt.state.ephemeral.len(), 2);

        rt.click("bot-btn-delete");
        rt.frame(0.5);
        rt.click("del-confirm");
        rt.frame(0.6);
        assert!(rt.state.confirm_delete_id.is_none());
        assert_eq!(rt.state.ephemeral.len(), 1);
        assert_eq!(rt.state.ephemeral[0].id, first_id);
        assert_eq!(rt.state.void_notes_cache.len(), 1);
        assert_eq!(rt.state.void_notes_cache[0].id, second_id);

        rt.click("bot-btn-delete");
        rt.frame(0.7);
        assert_eq!(rt.state.confirm_delete_id, Some(first_id.clone()));
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.8);
        assert!(rt.state.confirm_delete_id.is_none());
        assert_eq!(rt.state.ephemeral.len(), 1);
        assert_ne!(rt.state.ephemeral[0].id, first_id);
        assert!(rt.state.ephemeral[0].is_empty());
        assert_eq!(rt.state.void_notes_cache.len(), 2);
        assert!(rt.state.void_notes_cache.iter().any(|v| v.id == first_id));

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
    }

    #[test]
    fn suppress_delete_warning_deletes_immediately_from_bottom_bar_and_export_menu() {
        let mut app = test_app();
        app.settings.suppress_delete_warning = true;
        let first_id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&first_id, "One");
        let second = app.store.create_ephemeral("Two").unwrap();
        let second_id = second.id.clone();
        app.reload_notes();

        let mut rt = test_runtime(app);
        rt.enable_key_warnings();

        rt.click("bot-btn-delete");
        rt.frame(0.1);
        assert!(rt.state.confirm_delete_id.is_none());
        assert!(rt.find("delete-confirm-panel").is_none());
        assert_eq!(rt.state.ephemeral.len(), 1);
        assert_eq!(rt.state.ephemeral[0].id, first_id);
        assert!(rt.state.void_notes_cache.iter().any(|v| v.id == second_id));

        rt.click("bot-btn-export");
        rt.frame(0.2);
        assert!(rt.state.export_menu_open);
        assert!(rt.find("exp-m-delete").is_some());

        rt.click("exp-m-delete");
        rt.frame(0.3);
        assert!(!rt.state.export_menu_open);
        assert!(rt.state.confirm_delete_id.is_none());
        assert_eq!(rt.state.ephemeral.len(), 1);
        assert_ne!(rt.state.ephemeral[0].id, first_id);
        assert!(rt.state.ephemeral[0].is_empty());
        assert!(rt.state.void_notes_cache.iter().any(|v| v.id == first_id));

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
    }

    #[test]
    fn export_menu_and_bottom_bar_hide_delete_on_slotted_and_secondary_split_pane() {
        let mut app = test_app();
        let eph_id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&eph_id, "Ephemeral body");
        let mut rt = test_runtime(app);
        rt.enable_key_warnings();

        assert!(rt.find("bot-btn-delete").is_some());
        rt.click("bot-btn-export");
        rt.frame(0.1);
        assert!(rt.find("exp-m-delete").is_some());

        rt.click("exp-m-delete");
        rt.frame(0.2);
        assert!(!rt.state.export_menu_open);
        assert_eq!(rt.state.confirm_delete_id, Some(eph_id.clone()));
        rt.click("del-cancel");
        rt.frame(0.3);

        rt.update(|s, _| s.swap_space());
        rt.frame(0.4);
        assert!(rt.state.viewing_slotted);
        assert!(rt.find("bot-btn-delete").is_none());
        rt.click("bot-btn-export");
        rt.frame(0.5);
        assert!(rt.find("exp-m-delete").is_none());
        rt.click("bot-btn-export");
        rt.frame(0.55);

        rt.key(KeyEvent {
            key: Key::Command('d'),
            mods: Mods::CMD,
        });
        rt.frame(0.6);
        assert!(rt.state.confirm_delete_id.is_none());
        assert!(rt.state.void_notes_cache.is_empty());

        rt.update(|s, _| {
            s.viewing_slotted = false;
            s.toggle_split_screen();
            s.active_pane_is_secondary = true;
        });
        rt.frame(0.7);
        assert!(rt.state.settings.split_screen);
        assert!(rt.find("bot-btn-delete").is_none());
        rt.click("bot-btn-export");
        rt.frame(0.8);
        assert!(rt.find("exp-m-delete").is_none());
        rt.click("bot-btn-export");
        rt.frame(0.85);

        rt.key(KeyEvent {
            key: Key::Command('d'),
            mods: Mods::CMD,
        });
        rt.frame(0.9);
        assert!(rt.state.confirm_delete_id.is_none());
        assert!(rt.state.void_notes_cache.is_empty());

        rt.update(|s, _| {
            s.active_pane_is_secondary = false;
        });
        rt.frame(1.0);
        assert!(rt.find("bot-btn-delete").is_some());

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
    }

    #[test]
    fn search_pane_list_and_grid_delete_button_and_cmd_d_keep_search_open() {
        let mut app = test_app();
        let n1 = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&n1, "Note One");
        let n2 = app.store.create_ephemeral("Note Two").unwrap().id;
        let n3 = app.store.create_ephemeral("Note Three").unwrap().id;
        let n4 = app.store.create_ephemeral("Note Four").unwrap().id;
        app.reload_notes();

        let mut rt = test_runtime(app);
        rt.enable_key_warnings();

        rt.click("top-btn-search");
        rt.frame(0.1);
        assert!(rt.state.search_pane.open);
        assert!(!rt.state.settings.search_card_view);

        let del_n4 = format!("search-del-{}", n4.as_str());
        assert!(rt.find(&del_n4).is_some());
        rt.click(&del_n4);
        rt.frame(0.2);
        assert!(rt.state.search_pane.open);
        assert!(!rt.state.ephemeral.iter().any(|n| n.id == n4));
        assert!(rt.state.void_notes_cache.iter().any(|v| v.id == n4));

        rt.key(KeyEvent {
            key: Key::Command('d'),
            mods: Mods::CMD,
        });
        rt.frame(0.3);
        assert!(rt.state.search_pane.open);
        assert!(!rt.state.ephemeral.iter().any(|n| n.id == n3));
        assert!(rt.state.void_notes_cache.iter().any(|v| v.id == n3));

        rt.click("search-view-toggle");
        rt.frame(0.4);
        assert!(rt.state.settings.search_card_view);
        assert!(rt.state.search_pane.open);

        let del_n2 = format!("search-del-{}", n2.as_str());
        let card_n2 = element_info(&rt, &format!("search-item-{}", n2.as_str()));
        let del_n2_info = element_info(&rt, &del_n2);
        assert!(del_n2_info.rect[0] >= card_n2.rect[0]);
        assert!(del_n2_info.rect[0] + del_n2_info.rect[2] <= card_n2.rect[0] + card_n2.rect[2] + 0.5);

        rt.click(&del_n2);
        rt.frame(0.5);
        assert!(rt.state.search_pane.open);
        assert!(!rt.state.ephemeral.iter().any(|n| n.id == n2));
        assert!(rt.state.void_notes_cache.iter().any(|v| v.id == n2));

        rt.key(KeyEvent {
            key: Key::Command('d'),
            mods: Mods::CMD,
        });
        rt.frame(0.6);
        assert!(rt.state.search_pane.open);
        assert!(rt.state.void_notes_cache.iter().any(|v| v.id == n1));
        assert_eq!(rt.state.ephemeral.len(), 1);
        assert!(rt.state.ephemeral[0].is_empty());

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
    }

    #[test]
    fn bottom_bar_buttons_are_ordered_non_overlapping_and_inside_window() {
        let mut rt = test_runtime(test_app());
        rt.enable_key_warnings();
        rt.frame(0.1);

        let keys = [
            "bot-btn-image",
            "bot-btn-prev",
            "bot-btn-next",
            "bot-btn-split",
            "bot-btn-delete",
            "bot-btn-export",
        ];
        let rects: Vec<[f32; 4]> = keys.iter().map(|k| element_info(&rt, k).rect).collect();

        for (key, r) in keys.iter().zip(&rects) {
            assert!(r[0] >= 0.0, "{key} left edge {} < 0", r[0]);
            assert!(r[0] + r[2] <= 480.0, "{key} right edge {} > 480", r[0] + r[2]);
            assert!(r[1] >= 0.0 && r[1] + r[3] <= 560.0, "{key} y bounds out of 560");
        }
        for pair in rects.windows(2) {
            assert!(
                pair[0][0] + pair[0][2] < pair[1][0],
                "bottom buttons must be strictly ordered and non-overlapping: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
    }

    #[test]
    fn paste_screenshot_renders_inline_widget_opens_lightbox_and_removes_cleanly() {
        let mut rt = test_runtime(test_app());
        rt.enable_key_warnings();
        rt.frame(0.1);

        // Focus primary editor and type an intro line
        let id = rt.state.ephemeral[0].id.clone();
        rt.state.persist_note_by_id(&id, "Bug repro:");
        rt.state.sync_panes_to_notes();
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.2);

        // Simulate Cmd/Ctrl+V with a PNG screenshot on the clipboard
        let png = encode_rgba_to_png(64, 32, &vec![120u8; 64 * 32 * 4]);
        let clip_img = rune::ClipboardImage::from_png(png).expect("valid PNG");
        rt.paste_content(rune::ClipboardContent::new("").with_image(clip_img));
        rt.frame(0.3);
        rt.update(|s, _| s.drain_background_jobs_blocking(Duration::from_secs(5)));
        rt.frame(0.35);

        let content = rt.state.ephemeral[0].content.clone();
        assert!(
            content.starts_with("Bug repro:\n![screenshot](images/img-"),
            "unexpected content after screenshot paste: {content:?}"
        );

        // Wait for background image decode to complete, then render a frame
        let doc = crate::engine::markdown::parse_document(&content, false, false);
        assert_eq!(doc.images.len(), 1);
        let resolved =
            crate::storage::resolve_image_path(&rt.state.data_dir, &doc.images[0].url).unwrap();
        assert!(resolved.exists());
        let decoded = rt.state.images.get_or_load(&resolved, 2.0);
        assert_eq!(decoded.wait().unwrap(), [64, 32]);
        rt.update(|_, _| {});
        rt.frame(0.4);

        // Inline line_widget card and surface must be mounted with positive height
        let card = element_info(&rt, "img-card-primary-0");
        assert!(card.rect[2] >= 200.0 && card.rect[3] >= 48.0);
        let surface = element_info(&rt, "img-surface-primary-0");
        assert!(surface.rect[3] >= 48.0);

        // Clicking the image opens the lightbox
        rt.click("img-surface-primary-0");
        rt.frame(0.5);
        assert!(rt.state.lightbox_image.is_some());
        assert!(rt.find("image-lightbox-panel").is_some());

        // Pressing Escape dismisses the lightbox
        rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
        rt.frame(0.6);
        assert!(rt.state.lightbox_image.is_none());
        assert!(rt.find("image-lightbox-panel").is_none());

        // Clicking the inline Remove button removes the image markdown from the note
        rt.click("img-del-primary-0");
        rt.frame(0.7);
        assert!(
            !rt.state.ephemeral[0].content.contains("![screenshot]"),
            "expected image markdown removed: {:?}",
            rt.state.ephemeral[0].content
        );
        assert!(rt.find("img-card-primary-0").is_none());

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }

    #[test]
    fn drop_image_file_imports_into_data_dir_and_bundles_in_zip_export() {
        let mut app = test_app();
        let src_dir = std::env::temp_dir().join(format!("rustnotes-drop-src-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&src_dir).unwrap();
        let src_img = src_dir.join("Architecture Diagram.png");
        let png = encode_rgba_to_png(32, 24, &vec![200u8; 32 * 24 * 4]);
        std::fs::write(&src_img, &png).unwrap();

        app.handle_dropped_files(&[src_img.clone()], 1.0);
        app.drain_background_jobs_blocking(Duration::from_secs(5));
        let content = app.ephemeral[0].content.clone();
        assert!(
            content.contains("![Architecture Diagram](images/img-"),
            "expected dropped image markdown, got: {content:?}"
        );

        let doc = crate::engine::markdown::parse_document(&content, false, false);
        assert_eq!(doc.images.len(), 1);
        let rel = &doc.images[0].url;
        let saved_path = crate::storage::resolve_image_path(&app.data_dir, rel).unwrap();
        assert!(saved_path.exists());

        // ZIP export includes the referenced image under `images/...`
        let zip_path = app.data_dir.join("exports").join("bundle.zip");
        let count = crate::integrations::export_all_to_zip_with_images(
            &app.ephemeral,
            &zip_path,
            Some(&app.data_dir),
            &app.settings,
        )
        .unwrap();
        assert_eq!(count, 1);

        let file = std::fs::File::open(&zip_path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut found_img = false;
        for i in 0..archive.len() {
            let entry = archive.by_index(i).unwrap();
            if entry.name().ok().as_deref() == Some(rel.as_str()) {
                found_img = true;
            }
        }
        assert!(found_img, "expected {rel} bundled inside ZIP archive");

        let _ = std::fs::remove_dir_all(&src_dir);
        let _ = std::fs::remove_dir_all(&app.data_dir);
    }

    #[test]
    fn settings_appearance_font_picker_switches_filters_persists_and_resets() {
        let mut app = test_app();
        app.fonts.set_system_fonts_for_test(vec![
            ("JetBrains Mono".into(), true),
            ("Inter".into(), false),
            ("Georgia".into(), false),
        ]);
        let mut rt = test_runtime(app);
        rt.enable_key_warnings();

        rt.click("top-btn-settings");
        rt.frame(0.1);
        assert!(rt.state.settings_ui.open);
        assert_eq!(rt.state.settings_ui.tab, SettingsTab::Appearance);
        assert!(rt.find("app-font").is_some());
        assert!(rt.find("font-live-preview").is_some());
        assert!(rt.find("font-search").is_some());
        assert!(rt.find("font-opt-Meslo LG M").is_some());
        assert!(rt.find("font-opt-JetBrains Mono").is_some());
        assert!(rt.find("font-reset").is_none());

        // Scroll Font card into view and select JetBrains Mono
        rt.update(|_, tx| tx.scroll_to_instant("settings-scroll", 0.0, 380.0));
        rt.frame(0.2);
        rt.click("font-opt-JetBrains Mono");
        rt.frame(0.3);

        assert_eq!(rt.state.settings.font_family, "JetBrains Mono");
        assert_eq!(
            rt.state.store.load_settings().unwrap().font_family,
            "JetBrains Mono"
        );
        assert_eq!(
            rt.font_families(),
            ("Meslo LG M", "\"JetBrains Mono\", \"Meslo LG M\"")
        );
        assert!(rt.find("font-reset").is_some());

        // Filter to Proportional fonts
        rt.click("font-filter-2");
        rt.frame(0.4);
        assert!(rt.find("font-opt-Inter").is_some());
        assert!(rt.find("font-opt-Georgia").is_some());
        assert!(rt.find("font-opt-JetBrains Mono").is_none());

        // Search inside Proportional fonts by focusing and typing into font-search
        rt.click("font-search");
        rt.frame(0.45);
        rt.key(KeyEvent {
            key: Key::Text("geor".into()),
            mods: Mods::default(),
        });
        rt.frame(0.5);
        assert_eq!(rt.state.settings_ui.font_search_edit.text, "geor");
        assert!(rt.find("font-opt-Georgia").is_some());
        assert!(rt.find("font-opt-Inter").is_none());
        assert!(rt.find("font-search-clear").is_some());

        rt.click("font-search-clear");
        rt.frame(0.6);
        assert!(rt.state.settings_ui.font_search_edit.text.is_empty());
        assert!(rt.find("font-opt-Inter").is_some());

        // Reset restores bundled default Meslo LG M
        rt.click("font-reset");
        rt.frame(0.7);
        assert_eq!(rt.state.settings.font_family, DEFAULT_FONT_FAMILY);
        assert_eq!(
            rt.state.store.load_settings().unwrap().font_family,
            DEFAULT_FONT_FAMILY
        );
        assert_eq!(rt.font_families(), (DEFAULT_FONT_FAMILY, DEFAULT_FONT_FAMILY));
        assert!(rt.find("font-reset").is_none());

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }

    #[test]
    fn startup_applies_saved_font_family_on_first_frame() {
        let mut app = test_app();
        app.settings.font_family = "ui-monospace".into();
        app.save_settings();

        let mut rt = test_runtime(app);
        // Frame 0 in test_runtime runs poll() and applies saved font families
        assert_eq!(
            rt.font_families(),
            (DEFAULT_FONT_FAMILY, "ui-monospace, \"Meslo LG M\"")
        );

        // Clean up thread-local chosen families for sibling tests
        rt.update(|s, tx| s.reset_font_family(tx));
        rt.frame(0.1);
        assert_eq!(rt.font_families(), (DEFAULT_FONT_FAMILY, DEFAULT_FONT_FAMILY));
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }

    #[test]
    fn import_font_files_rejects_corrupt_and_persists_valid_font() {
        let mut rt = test_runtime(test_app());
        let src_dir =
            std::env::temp_dir().join(format!("rustnotes-font-imp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&src_dir).unwrap();

        // Corrupt font file is rejected without copying to <data_dir>/fonts
        let bad_path = src_dir.join("broken.ttf");
        std::fs::write(&bad_path, b"not a real font").unwrap();
        rt.update({
            let bad = bad_path.clone();
            move |s, tx| {
                assert_eq!(s.import_font_files(&[bad], tx), 0);
            }
        });
        rt.frame(0.1);
        assert!(!rt.state.data_dir.join("fonts").exists());
        assert!(rt
            .state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Couldn't import font")));

        // Valid TTF file is accepted, copied to <data_dir>/fonts, and registered
        let good_path = src_dir.join("MesloCopy.ttf");
        std::fs::write(&good_path, crate::ui::fonts::APP_FONTS[0]).unwrap();
        rt.update({
            let good = good_path.clone();
            move |s, tx| {
                assert_eq!(s.import_font_files(&[good], tx), 1);
            }
        });
        rt.frame(0.2);
        assert!(rt.state.data_dir.join("fonts").join("MesloCopy.ttf").exists());
        assert!(rt
            .state
            .toast
            .as_ref()
            .is_some_and(|(m, _)| m.contains("Added font")));

        // Clean up
        rt.update(|s, tx| s.reset_font_family(tx));
        rt.frame(0.3);
        let _ = std::fs::remove_dir_all(&src_dir);
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }

    #[test]
    fn settings_sync_tab_renders_and_updates_privacy_gate() {
        let mut app = test_app();
        app.open_settings_tab(SettingsTab::Sync);
        let mut rt = test_runtime(app);
        rt.frame(0.1);
        assert!(rt.find("sync-config-card").is_some());
        assert!(rt.find("sync-status-card").is_some());
        assert!(rt.find("sync-url-input").is_some());
        assert!(rt.find("sync-now-btn").is_some());
        assert!(rt.find("sync-test-btn").is_some());
        assert!(!rt.state.settings.privacy_allow_sync);

        rt.click("sync-enable-toggle");
        rt.frame(0.2);
        assert!(rt.state.settings.privacy_allow_sync);
        assert!(rt.state.store.load_settings().unwrap().privacy_allow_sync);

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
    }

    #[test]
    fn settings_sync_token_input_stays_mounted_after_first_keystroke() {
        let mut app = test_app();
        app.open_settings_tab(SettingsTab::Sync);
        let mut rt = test_runtime(app);
        rt.frame(0.1);

        assert!(!rt.state.settings_ui.sync_show_token);
        assert!(rt.find("sync-token-input").is_some());

        // Focus empty token field and type the first character
        rt.click("sync-token-input");
        rt.frame(0.2);
        rt.key(KeyEvent {
            key: Key::Text("s".into()),
            mods: Mods::default(),
        });
        rt.frame(0.3);

        // Input must stay mounted and visible so user can continue typing
        assert!(rt.state.settings_ui.sync_show_token);
        assert_eq!(rt.state.settings.sync_auth_token, "s");
        assert!(rt.find("sync-token-input").is_some());
        assert!(rt.find("sync-token-masked").is_none());

        // Type second character without re-clicking
        rt.key(KeyEvent {
            key: Key::Text("e".into()),
            mods: Mods::default(),
        });
        rt.frame(0.4);
        assert_eq!(rt.state.settings.sync_auth_token, "se");
        assert!(rt.find("sync-token-input").is_some());

        // Clicking Hide masks the non-empty token; Edit / Show restores the input
        rt.click("sync-token-toggle");
        rt.frame(0.5);
        assert!(!rt.state.settings_ui.sync_show_token);
        assert!(rt.find("sync-token-masked").is_some());
        assert!(rt.find("sync-token-input").is_none());

        rt.click("sync-token-toggle");
        rt.frame(0.6);
        assert!(rt.state.settings_ui.sync_show_token);
        assert!(rt.find("sync-token-input").is_some());
    }

    #[test]
    fn sync_followup_is_bounded_and_respects_cooldown_and_flushes_dirty_notes() {
        let mut app = test_app();
        app.settings.privacy_allow_sync = true;
        app.settings.sync_server_url = "https://sync.example.com".to_owned();
        app.settings.sync_auth_token = "tok".to_owned();
        app.auto_sync_startup_done = true;

        // Stage a dirty note edit before a SyncEvent::Completed arrives
        let note_id = app.current_ephemeral().id.clone();
        app.stage_note_edit(&note_id, "In-flight local keystroke");
        assert!(app.dirty_notes.contains_key(&note_id));

        let empty_resp = |had_conflicts: bool| crate::integrations::SyncBatchResponse {
            server_url: "https://sync.example.com".to_owned(),
            pushed_snapshot: HashMap::new(),
            accepted: Vec::new(),
            remote_records: Vec::new(),
            new_cursor: 1,
            uploaded_images: Vec::new(),
            downloaded_images: Vec::new(),
            had_conflicts,
            rejected_non_conflict: vec![("bad-id".to_owned(), "content_too_large".to_owned())],
            skipped_images: Vec::new(),
            r2_disabled: false,
        };

        // 1. Non-conflict rejection does NOT arm sync_followup_needed, and flushes dirty_notes
        app.sync_tx
            .send(SyncEvent::Completed {
                manual: false,
                result: Box::new(Ok(empty_resp(false))),
            })
            .unwrap();
        assert!(app.drain_sync_events(10.0));
        assert!(app.dirty_notes.is_empty());
        assert_eq!(
            app.store.get_note(&note_id).unwrap().unwrap().content,
            "In-flight local keystroke"
        );
        assert!(!app.sync_followup_needed);
        assert_eq!(app.sync_followup_attempts, 0);

        // 2. Repeated conflict responses arm a cooldown and cap at 3 follow-up attempts
        for attempt in 1..=3u8 {
            let now = 20.0 + attempt as f64;
            app.sync_tx
                .send(SyncEvent::Completed {
                    manual: false,
                    result: Box::new(Ok(empty_resp(true))),
                })
                .unwrap();
            app.drain_sync_events(now);
            assert!(app.sync_followup_needed);
            assert_eq!(app.sync_followup_attempts, attempt);
            assert_eq!(app.sync_followup_at_secs, Some(now + 1.0));
        }

        // 4th consecutive conflict hits the cap and stops re-arming
        app.sync_tx
            .send(SyncEvent::Completed {
                manual: false,
                result: Box::new(Ok(empty_resp(true))),
            })
            .unwrap();
        app.drain_sync_events(30.0);
        assert!(!app.sync_followup_needed);
        assert_eq!(app.sync_followup_attempts, 3);
        assert_eq!(app.sync_followup_at_secs, None);

        // A clean sync resets the attempt counter
        app.sync_tx
            .send(SyncEvent::Completed {
                manual: false,
                result: Box::new(Ok(empty_resp(false))),
            })
            .unwrap();
        app.drain_sync_events(35.0);
        assert_eq!(app.sync_followup_attempts, 0);
        assert!(!app.sync_followup_needed);
    }

    #[test]
    fn stage_note_edit_defers_sqlite_write_until_flush_or_drop() {
        let dir = std::env::temp_dir().join(format!(
            "rustnotes-debounced-flush-{}-{}",
            std::process::id(),
            NoteId::new().as_str()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let note_id;
        {
            let mut app = RustNotesApp::new(AppLaunchConfig {
                data_dir: dir.clone(),
                custom_data_dir: Some(dir.clone()),
                demo: false,
                debug: false,
                auto_update_check: false,
                exit_after_ms: None,
                ipc_rx: None,
            })
            .expect("launch");
            note_id = app.ephemeral[0].id.clone();

            app.stage_note_edit(&note_id, "first staged edit");
            assert_eq!(app.ephemeral[0].content, "first staged edit");
            assert!(app.dirty_notes.contains_key(&note_id));

            // SQLite has not been written yet before flush
            let on_disk_before = app
                .store
                .list_ephemeral()
                .unwrap()
                .into_iter()
                .find(|n| n.id == note_id)
                .unwrap()
                .content;
            assert_ne!(on_disk_before, "first staged edit");

            // Explicit flush writes to SQLite and clears dirty_notes
            app.flush_dirty_notes();
            assert!(app.dirty_notes.is_empty());
            let on_disk_after = app
                .store
                .list_ephemeral()
                .unwrap()
                .into_iter()
                .find(|n| n.id == note_id)
                .unwrap()
                .content;
            assert_eq!(on_disk_after, "first staged edit");

            // Stage another edit and drop without explicitly flushing
            app.stage_note_edit(&note_id, "flushed on drop");
            assert!(app.dirty_notes.contains_key(&note_id));
        }

        // Reopen store and verify Drop flushed the dirty note with zero loss
        let store = NoteStore::open(&dir.join("notes.db")).expect("reopen");
        let persisted = store
            .list_ephemeral()
            .unwrap()
            .into_iter()
            .find(|n| n.id == note_id)
            .unwrap()
            .content;
        assert_eq!(persisted, "flushed on drop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encode_rgba_to_png_compresses_4k_and_decodes_cleanly() {
        let w = 3840u32;
        let h = 2160u32;
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        for y in 0..h {
            let row_base = (y as usize) * (w as usize) * 4;
            for x in 0..w {
                let idx = row_base + (x as usize) * 4;
                rgba[idx] = ((x / 16) % 256) as u8;
                rgba[idx + 1] = ((y / 16) % 256) as u8;
                rgba[idx + 2] = if (x / 128 + y / 128) % 2 == 0 { 48 } else { 72 };
                rgba[idx + 3] = 255;
            }
        }
        let png = encode_rgba_to_png(w, h, &rgba);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert!(
            png.len() < 4 * 1024 * 1024,
            "expected 4K PNG < 4 MB, got {} bytes",
            png.len()
        );
        let clip = rune::ClipboardImage::from_png(png.clone()).expect("4K PNG must decode in Rune");
        assert_eq!(clip.png(), png.as_slice());
    }

    #[test]
    fn background_ocr_triggers_immediately_and_drains_cleanly() {
        let mut app = test_app();
        let src_dir =
            std::env::temp_dir().join(format!("rustnotes-ocr-bg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&src_dir).unwrap();
        let img_path = src_dir.join("sample.png");
        let png = encode_rgba_to_png(64, 32, &vec![255u8; 64 * 32 * 4]);
        std::fs::write(&img_path, &png).unwrap();

        let started = Instant::now();
        app.ocr_image_at_path(&img_path, false, 0, 1.0);
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(50),
            "ocr_image_at_path blocked UI thread for {elapsed:?}"
        );
        assert_eq!(app.pending_bg_jobs, 1);
        assert_eq!(
            app.toast.as_ref().map(|(m, _)| m.as_str()),
            Some("Running OCR…")
        );

        app.drain_background_jobs_blocking(Duration::from_secs(10));
        assert_eq!(app.pending_bg_jobs, 0);
        assert_ne!(
            app.toast.as_ref().map(|(m, _)| m.as_str()),
            Some("Running OCR…")
        );

        let _ = std::fs::remove_dir_all(&src_dir);
        let _ = std::fs::remove_dir_all(&app.data_dir);
    }

    #[test]
    fn background_image_drop_persists_on_immediate_drop_and_supports_undo() {
        let dir = std::env::temp_dir().join(format!(
            "rustnotes-bg-drop-{}",
            uuid::Uuid::new_v4()
        ));
        let src_dir = std::env::temp_dir().join(format!(
            "rustnotes-bg-drop-src-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&src_dir).unwrap();
        let src_img = src_dir.join("diagram.png");
        std::fs::write(&src_img, encode_rgba_to_png(16, 16, &vec![90u8; 16 * 16 * 4])).unwrap();

        // 1. Verify Cmd+Z undoes background image paste in a single step
        {
            let mut rt = test_runtime(test_app());
            let id = rt.state.ephemeral[0].id.clone();
            rt.state.persist_note_by_id(&id, "Intro");
            rt.state.sync_panes_to_notes();
            rt.click(PRIMARY_EDITOR_KEY);
            rt.frame(0.1);

            let png = encode_rgba_to_png(16, 16, &vec![180u8; 16 * 16 * 4]);
            assert!(rt
                .state
                .insert_image_bytes_in_pane(false, &png, "png", "shot", 0.2));
            rt.state.drain_background_jobs_blocking(Duration::from_secs(5));
            rt.frame(0.3);
            assert!(rt.state.ephemeral[0].content.contains("![shot](images/img-"));

            rt.key(KeyEvent {
                key: Key::Text("z".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            });
            rt.frame(0.4);
            assert_eq!(rt.state.ephemeral[0].content, "Intro");
            let _ = std::fs::remove_dir_all(&rt.state.data_dir);
        }

        // 2. Verify immediate Drop after handle_dropped_files waits and persists to SQLite
        let note_id;
        {
            let mut app = RustNotesApp::new(AppLaunchConfig {
                data_dir: dir.clone(),
                custom_data_dir: Some(dir.clone()),
                demo: false,
                debug: false,
                auto_update_check: false,
                exit_after_ms: None,
                ipc_rx: None,
            })
            .expect("launch");
            note_id = app.ephemeral[0].id.clone();
            app.handle_dropped_files(std::slice::from_ref(&src_img), 1.0);
        }
        let store = NoteStore::open(&dir.join("notes.db")).expect("reopen");
        let persisted = store
            .list_ephemeral()
            .unwrap()
            .into_iter()
            .find(|n| n.id == note_id)
            .unwrap()
            .content;
        assert!(
            persisted.contains("![diagram](images/img-"),
            "expected Drop to drain and persist dropped image, got: {persisted:?}"
        );

        let _ = std::fs::remove_dir_all(&src_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inline_image_cards_have_zero_layout_shift_from_loading_to_loaded() {
        let mut app = test_app();
        let cases: &[(&str, u32, u32)] = &[
            ("wide", 1200, 400),
            ("tall", 400, 1200),
            ("square", 600, 600),
            ("small", 120, 80),
            ("oversized", 2000, 1079),
        ];
        let mut lines = vec!["# Image Stability".to_owned()];
        let mut paths = Vec::new();
        for &(label, w, h) in cases {
            let png = encode_rgba_to_png(w, h, &vec![128u8; (w * h * 4) as usize]);
            let rel = crate::storage::save_image_bytes(&app.data_dir, &png, "png").unwrap();
            let resolved = crate::storage::resolve_image_path(&app.data_dir, &rel).unwrap();
            paths.push((label, resolved));
            lines.push(format!("![{label}]({rel})"));
        }
        // Also include an SVG to verify vector intrinsic dimensions match loading -> loaded
        let svg_bytes = br##"<svg xmlns="http://www.w3.org/2000/svg" width="480" height="240" viewBox="0 0 480 240"><rect width="480" height="240" fill="#4f46e5"/></svg>"##;
        let svg_rel = crate::storage::save_image_bytes(&app.data_dir, svg_bytes, "svg").unwrap();
        let svg_resolved = crate::storage::resolve_image_path(&app.data_dir, &svg_rel).unwrap();
        paths.push(("svg", svg_resolved));
        lines.push(format!("![svg]({svg_rel})"));

        let body = lines.join("\n");
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, &body);
        app.sync_panes_to_notes();

        let mut rt = test_runtime(app);

        // Capture card rects immediately on the initial frame (before waiting for async decode).
        let mut loading_rects = Vec::new();
        let mut saw_loading = 0usize;
        for (i, (label, _)) in paths.iter().enumerate() {
            let key = format!("img-card-primary-{i}");
            let info = element_info(&rt, &key);
            assert!(
                info.rect[3] > 0.0,
                "expected positive loading card height for {label} ({key})"
            );
            if rt.find(&format!("img-loading-surface-primary-{i}")).is_some() {
                saw_loading += 1;
            }
            loading_rects.push(info.rect);
        }
        assert!(
            saw_loading > 0,
            "expected at least one image to still be in loading state on the initial frame"
        );

        // Wait for every image to finish async decoding, then render a fresh frame.
        for (_, p) in &paths {
            let decoded = rt.state.images.get_or_load(p, 2.0);
            decoded.wait().expect("image decode succeeded");
        }
        rt.update(|_, _| {});
        rt.frame(0.5);

        let max_img_w = (480.0_f32 - 68.0).clamp(180.0, 540.0);
        for (i, (label, p)) in paths.iter().enumerate() {
            let key = format!("img-card-primary-{i}");
            let loaded = element_info(&rt, &key);
            let dh = (loaded.rect[3] - loading_rects[i][3]).abs();
            let dw = (loaded.rect[2] - loading_rects[i][2]).abs();
            assert_eq!(
                dh, 0.0,
                "expected 0.0 px height shift for {label}: loading={} loaded={}",
                loading_rects[i][3], loaded.rect[3]
            );
            assert_eq!(
                dw, 0.0,
                "expected 0.0 px width shift for {label}: loading={} loaded={}",
                loading_rects[i][2], loaded.rect[2]
            );
            let surface = element_info(&rt, &format!("img-surface-primary-{i}"));
            let (pw, ph) = rt.state.images.probe_dimensions(p).expect("probed dims");
            let (expected_w, expected_h) = crate::ui::editor::compute_inline_image_card_layout(
                pw as f32, ph as f32, max_img_w,
            );
            assert_eq!(
                (surface.rect[3] - expected_h).abs(),
                0.0,
                "probed layout height mismatch for {label}: probed={expected_h} actual={}",
                surface.rect[3]
            );
            assert_eq!(
                (loaded.rect[2] - expected_w).abs(),
                0.0,
                "probed layout width mismatch for {label}: probed={expected_w} actual={}",
                loaded.rect[2]
            );
        }

        // Verify dims_cache caches reads and invalidates cleanly on file replacement.
        let sample_path = &paths[3].1;
        assert_eq!(rt.state.images.probe_dimensions(sample_path), Some((120, 80)));
        let replacement_png = encode_rgba_to_png(300, 150, &vec![90u8; 300 * 150 * 4]);
        std::fs::write(sample_path, &replacement_png).unwrap();
        // Still returns cached value until invalidated.
        assert_eq!(rt.state.images.probe_dimensions(sample_path), Some((120, 80)));
        rt.state.images.invalidate(sample_path);
        assert_eq!(rt.state.images.probe_dimensions(sample_path), Some((300, 150)));

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }

    #[test]
    fn find_bar_cmd_g_stepping_and_search_find_mutual_exclusion() {
        let mut app = test_app();
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "alpha beta alpha gamma alpha");
        app.sync_panes_to_notes();

        let mut rt = test_runtime(app);
        rt.enable_key_warnings();
        rt.frame(0.1);

        // Cmd+Shift+F opens Find bar
        rt.key(KeyEvent {
            key: Key::Command('f'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(0.2);
        assert!(rt.state.find_bar.open);
        assert!(!rt.state.search_pane.open);

        // Populate pattern and recompute matches
        rt.update(|s, _| {
            s.find_bar.pattern_edit.replace_text("alpha");
            s.recompute_find_matches();
        });
        rt.frame(0.25);
        assert_eq!(rt.state.find_bar.matches.len(), 3);
        assert_eq!(rt.state.find_bar.active_match_idx, 0);

        // Cmd+G steps forward through matches
        rt.key(KeyEvent {
            key: Key::Command('g'),
            mods: Mods::CMD,
        });
        rt.frame(0.3);
        assert_eq!(rt.state.find_bar.active_match_idx, 1);

        rt.key(KeyEvent {
            key: Key::Command('g'),
            mods: Mods::CMD,
        });
        rt.frame(0.35);
        assert_eq!(rt.state.find_bar.active_match_idx, 2);

        // Cmd+Shift+G steps backward
        rt.key(KeyEvent {
            key: Key::Command('g'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(0.4);
        assert_eq!(rt.state.find_bar.active_match_idx, 1);

        // Cmd+F while Find is open closes Find and opens Search
        rt.key(KeyEvent {
            key: Key::Command('f'),
            mods: Mods::CMD,
        });
        rt.frame(0.45);
        assert!(rt.state.search_pane.open);
        assert!(!rt.state.find_bar.open);

        // Cmd+Shift+F while Search is open closes Search and opens Find
        rt.key(KeyEvent {
            key: Key::Command('f'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(0.5);
        assert!(rt.state.find_bar.open);
        assert!(!rt.state.search_pane.open);

        // Escape closes Find and restores editor focus
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.55);
        assert!(!rt.state.find_bar.open);
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
    }

    #[test]
    fn cmd_zero_resets_text_size_and_cmd_comma_toggles_settings_with_focus() {
        let mut rt = test_runtime(test_app());
        rt.enable_key_warnings();
        rt.frame(0.1);

        // Increase text size, then reset with Cmd+0
        rt.key(KeyEvent {
            key: Key::Command('='),
            mods: Mods::CMD,
        });
        rt.key(KeyEvent {
            key: Key::Command('='),
            mods: Mods::CMD,
        });
        rt.frame(0.2);
        assert_eq!(rt.state.settings.text_size, TextSize::Xl);

        rt.key(KeyEvent {
            key: Key::Command('0'),
            mods: Mods::CMD,
        });
        rt.frame(0.3);
        assert_eq!(rt.state.settings.text_size, TextSize::default());
        assert_eq!(
            rt.state.store.load_settings().unwrap().text_size,
            TextSize::default()
        );
        assert_eq!(
            rt.state.toast.as_ref().map(|(m, _)| m.as_str()),
            Some("Text size reset")
        );

        // Cmd+, opens Settings, second Cmd+, closes Settings and restores editor focus
        rt.key(KeyEvent {
            key: Key::Command(','),
            mods: Mods::CMD,
        });
        rt.frame(0.4);
        assert!(rt.state.settings_ui.open);

        rt.key(KeyEvent {
            key: Key::Command(','),
            mods: Mods::CMD,
        });
        rt.frame(0.5);
        assert!(!rt.state.settings_ui.open);
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
    }

    #[test]
    fn void_modal_keyboard_restore_and_popup_close_focus_restoration() {
        let mut app = test_app();
        let n1 = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&n1, "First lost note");
        let n2 = app.store.create_ephemeral("Second lost note").unwrap().id;
        app.reload_notes();
        app.delete_ephemeral_note(&n1);
        app.delete_ephemeral_note(&n2);

        let mut rt = test_runtime(app);
        rt.enable_key_warnings();
        rt.frame(0.1);

        // Open Void modal and navigate with Down/Up/Enter
        rt.click("top-btn-void");
        rt.frame(0.2);
        assert!(rt.state.void_modal.open);
        assert_eq!(rt.state.void_notes_cache.len(), 2);
        assert_eq!(rt.state.void_modal.selected_idx, 0);

        let target_id = rt.state.void_notes_cache[1].id.clone();
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(0.25);
        assert_eq!(rt.state.void_modal.selected_idx, 1);

        rt.key(KeyEvent {
            key: Key::Up,
            mods: Mods::default(),
        });
        rt.frame(0.3);
        assert_eq!(rt.state.void_modal.selected_idx, 0);

        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(0.35);
        assert_eq!(rt.state.void_modal.selected_idx, 1);

        // Enter restores selected Void note and restores editor focus
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.4);
        assert!(!rt.state.void_modal.open);
        assert_eq!(rt.state.current_ephemeral().id, target_id);
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);

        // Close button restores editor focus
        rt.click("top-btn-void");
        rt.frame(0.45);
        assert!(rt.state.void_modal.open);
        rt.click("void-close-btn");
        rt.frame(0.5);
        assert!(!rt.state.void_modal.open);
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);

        // Backdrop click restores editor focus
        rt.click("top-btn-void");
        rt.frame(0.55);
        assert!(rt.state.void_modal.open);
        primary_click_at(&mut rt, 4.0, 4.0);
        assert!(!rt.state.void_modal.open);
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);

        // Export popup toggle & backdrop restore editor focus
        rt.click("bot-btn-export");
        rt.frame(0.6);
        assert!(rt.state.export_menu_open);
        rt.click("bot-btn-export");
        rt.frame(0.65);
        assert!(!rt.state.export_menu_open);
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);

        rt.click("bot-btn-export");
        rt.frame(0.7);
        assert!(rt.state.export_menu_open);
        primary_click_at(&mut rt, 120.0, 140.0);
        assert!(!rt.state.export_menu_open);
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
    }

    #[test]
    fn split_screen_cmd_t_switches_panes_cmd_brackets_step_slots_and_indicator_moves() {
        let mut rt = test_runtime(test_app());
        rt.enable_key_warnings();
        rt.frame(0.1);

        // Toggle split screen via bottom button -> restores editor focus
        rt.click("bot-btn-split");
        rt.frame(0.2);
        assert!(rt.state.settings.split_screen);
        assert!(!rt.state.active_pane_is_secondary);
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);

        let ind_primary = element_info(&rt, "pane-active-indicator");
        assert!(
            ind_primary.rect[0] < 240.0 && ind_primary.rect[3] >= 2.0,
            "expected primary pane active indicator on left half, got {:?}",
            ind_primary.rect
        );

        // Cmd+T switches focus to secondary pane in split screen
        rt.key(KeyEvent {
            key: Key::Command('t'),
            mods: Mods::CMD,
        });
        rt.frame(0.3);
        assert!(rt.state.active_pane_is_secondary);
        assert!(element_info(&rt, SECONDARY_EDITOR_KEY).focused);

        let ind_secondary = element_info(&rt, "pane-active-indicator");
        assert!(
            ind_secondary.rect[0] >= 240.0 && ind_secondary.rect[3] >= 2.0,
            "expected secondary pane active indicator on right half, got {:?}",
            ind_secondary.rect
        );

        // Cmd+] / Cmd+[ step active_slot when secondary pane is focused
        assert_eq!(rt.state.active_slot.get(), 0);
        rt.key(KeyEvent {
            key: Key::Command(']'),
            mods: Mods::CMD,
        });
        rt.frame(0.4);
        assert_eq!(rt.state.active_slot.get(), 1);
        assert!(element_info(&rt, SECONDARY_EDITOR_KEY).focused);

        rt.key(KeyEvent {
            key: Key::Command('['),
            mods: Mods::CMD,
        });
        rt.frame(0.5);
        assert_eq!(rt.state.active_slot.get(), 0);
        assert!(element_info(&rt, SECONDARY_EDITOR_KEY).focused);

        // Cmd+T returns focus to primary pane
        rt.key(KeyEvent {
            key: Key::Command('t'),
            mods: Mods::CMD,
        });
        rt.frame(0.6);
        assert!(!rt.state.active_pane_is_secondary);
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);
        let ind_back = element_info(&rt, "pane-active-indicator");
        assert!(ind_back.rect[0] < 240.0);

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
    }

    #[test]
    fn missing_and_corrupt_inline_image_cards_support_retry_and_recovery() {
        let mut app = test_app();
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "Doc:\n![missing](images/missing-shot.png)");
        app.sync_panes_to_notes();

        let mut rt = test_runtime(app);
        rt.enable_key_warnings();
        rt.frame(0.1);

        assert!(rt.find("img-missing-card-primary-0").is_some());
        assert!(rt.find("img-missing-retry-primary-0").is_some());
        assert!(rt.find("img-missing-del-primary-0").is_some());

        // Clicking Retry while still missing notifies user
        rt.click("img-missing-retry-primary-0");
        rt.frame(0.2);
        assert_eq!(
            rt.state.toast.as_ref().map(|(m, _)| m.as_str()),
            Some("Image still missing")
        );

        // Restore file as corrupt bytes while missing card is still displayed, then click Retry
        let (rx, ry) = rt
            .find("img-missing-retry-primary-0")
            .expect("missing retry button center");
        let img_dir = rt.state.data_dir.join(IMAGES_DIR_NAME);
        std::fs::create_dir_all(&img_dir).unwrap();
        let img_path = img_dir.join("missing-shot.png");
        std::fs::write(&img_path, b"not a valid png").unwrap();

        primary_click_at(&mut rt, rx, ry);
        assert_eq!(
            rt.state.toast.as_ref().map(|(m, _)| m.as_str()),
            Some("Retrying image…")
        );
        let _ = rt.state.images.get_or_load(&img_path, 2.0).wait();
        rt.update(|_, _| {});
        rt.frame(0.3);

        assert!(rt.find("img-err-card-primary-0").is_some());
        assert!(rt.find("img-retry-primary-0").is_some());
        assert!(rt.find("img-del-primary-0").is_some());

        // Replace with valid PNG and click Retry -> recovers to normal image card
        let valid_png = encode_rgba_to_png(48, 32, &vec![140u8; 48 * 32 * 4]);
        std::fs::write(&img_path, &valid_png).unwrap();
        rt.click("img-retry-primary-0");
        rt.frame(0.35);
        assert_eq!(
            rt.state.toast.as_ref().map(|(m, _)| m.as_str()),
            Some("Retrying image…")
        );
        let recovered = rt.state.images.get_or_load(&img_path, 2.0);
        assert_eq!(recovered.wait().unwrap(), [48, 32]);
        rt.update(|_, _| {});
        rt.frame(0.4);

        assert!(rt.find("img-card-primary-0").is_some());
        assert!(rt.find("img-err-card-primary-0").is_none());

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }

    #[test]
    fn app_image_cache_keys_by_scale_evicts_lru_only_and_invalidates_all_scales() {
        let dir = std::env::temp_dir().join(format!("rustnotes-cache-lru-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cache = AppImageCache::new(Arc::new(|| {}));

        // 1. Scale keying: 1.0 vs 2.0 are stored under distinct cache keys for both inline and full.
        let p0 = dir.join("img-0.png");
        let png_small = encode_rgba_to_png(16, 16, &vec![90u8; 16 * 16 * 4]);
        std::fs::write(&p0, &png_small).unwrap();

        assert_eq!(scale_key(1.0), 100);
        assert_eq!(scale_key(2.0), 200);
        assert_eq!(scale_key(0.5), 100);

        let inline_1x = cache.get_or_load(&p0, 1.0);
        let inline_2x = cache.get_or_load(&p0, 2.0);
        assert_ne!(inline_1x.id(), inline_2x.id());
        assert_eq!(cache.inline_len(), 2);
        assert!(cache.inline_contains(&p0, 1.0));
        assert!(cache.inline_contains(&p0, 2.0));
        assert_eq!(cache.get_or_load(&p0, 1.0).id(), inline_1x.id());
        assert_eq!(cache.get_or_load(&p0, 2.0).id(), inline_2x.id());

        let _full_1x = cache.load_full(&p0, 1.0);
        let _full_2x = cache.load_full(&p0, 2.0);
        assert_eq!(cache.full_len(), 2);
        assert!(cache.full_contains(&p0, 1.0));
        assert!(cache.full_contains(&p0, 2.0));

        // Invalidate removes ALL scales from both inline and full caches so modified files reload.
        drop(inline_1x);
        drop(inline_2x);
        drop(_full_1x);
        drop(_full_2x);
        cache.invalidate(&p0);
        assert_eq!(cache.inline_len(), 0);
        assert_eq!(cache.full_len(), 0);
        assert!(!cache.inline_contains(&p0, 1.0));
        assert!(!cache.inline_contains(&p0, 2.0));
        assert!(!cache.full_contains(&p0, 1.0));
        assert!(!cache.full_contains(&p0, 2.0));

        let png_resized = encode_rgba_to_png(40, 24, &vec![120u8; 40 * 24 * 4]);
        std::fs::write(&p0, &png_resized).unwrap();
        assert_eq!(cache.get_or_load(&p0, 2.0).wait().unwrap(), [40, 24]);

        // 2. Inline cache true LRU eviction at capacity 64 (evicts LRU only, preserves MRU).
        let inline_cache = AppImageCache::new(Arc::new(|| {}));
        for i in 0..INLINE_IMAGE_CACHE_CAPACITY {
            let p = dir.join(format!("inline-{i}.png"));
            let _ = inline_cache.get_or_load(&p, 1.0);
        }
        assert_eq!(inline_cache.inline_len(), INLINE_IMAGE_CACHE_CAPACITY);
        // Touch entry 0 so entry 1 becomes the LRU.
        let _ = inline_cache.get_or_load(&dir.join("inline-0.png"), 1.0);
        // Inserting one more evicts ONLY entry 1 (preserving entry 0 and the other 62 entries).
        let extra_path = dir.join("inline-extra.png");
        let _ = inline_cache.get_or_load(&extra_path, 1.0);
        assert_eq!(inline_cache.inline_len(), INLINE_IMAGE_CACHE_CAPACITY);
        assert!(!inline_cache.inline_contains(&dir.join("inline-1.png"), 1.0));
        assert!(inline_cache.inline_contains(&dir.join("inline-0.png"), 1.0));
        assert!(inline_cache.inline_contains(&dir.join("inline-2.png"), 1.0));
        assert!(inline_cache.inline_contains(&dir.join("inline-63.png"), 1.0));
        assert!(inline_cache.inline_contains(&extra_path, 1.0));

        // 3. Full-res cache true LRU eviction at capacity 8.
        let full_cache = AppImageCache::new(Arc::new(|| {}));
        for i in 0..FULL_IMAGE_CACHE_CAPACITY {
            let p = dir.join(format!("full-{i}.png"));
            let _ = full_cache.load_full(&p, 2.0);
        }
        assert_eq!(full_cache.full_len(), FULL_IMAGE_CACHE_CAPACITY);
        // Touch entry 0 so entry 1 becomes LRU.
        let _ = full_cache.load_full(&dir.join("full-0.png"), 2.0);
        let full_extra = dir.join("full-extra.png");
        let _ = full_cache.load_full(&full_extra, 2.0);
        assert_eq!(full_cache.full_len(), FULL_IMAGE_CACHE_CAPACITY);
        assert!(!full_cache.full_contains(&dir.join("full-1.png"), 2.0));
        assert!(full_cache.full_contains(&dir.join("full-0.png"), 2.0));
        assert!(full_cache.full_contains(&dir.join("full-7.png"), 2.0));
        assert!(full_cache.full_contains(&full_extra, 2.0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn orphan_image_cleanup_preserves_active_slotted_void_and_undo_images() {
        let dir = std::env::temp_dir().join(format!("rustnotes-orphan-gc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("notes.db");
        let png = encode_rgba_to_png(16, 16, &vec![100u8; 16 * 16 * 4]);

        let write_img = |name: &str| {
            let images_dir = dir.join(IMAGES_DIR_NAME);
            std::fs::create_dir_all(&images_dir).unwrap();
            let path = images_dir.join(name);
            std::fs::write(&path, &png).unwrap();
            path
        };

        let store = NoteStore::open(&db_path).unwrap();
        let mut app = RustNotesApp::from_store(
            store,
            AppLaunchConfig {
                data_dir: dir.clone(),
                custom_data_dir: None,
                demo: false,
                debug: false,
                auto_update_check: false,
                exit_after_ms: None,
                ipc_rx: None,
            },
        )
        .unwrap();

        let p_eph = write_img("img-eph.png");
        let p_slot = write_img("img-slot.png");
        let p_void_one = write_img("img-void-one.png");
        let p_void_two = write_img("img-void-two.png");
        let p_undo = write_img("img-undo.png");
        let p_orphan = write_img("img-orphan.png");
        let p_tmp = write_img(".img-inflight.png.abc.tmp");

        // Reference images in active ephemeral, slotted, and two notes destined for The Void.
        let eph_id = app.ephemeral[0].id.clone();
        let eph_text = "Active\n![a](images/img-eph.png)\n![u](images/img-undo.png)\n";
        app.persist_note_by_id(&eph_id, eph_text);
        app.sync_panes_to_notes();

        let slot_id = app.slotted[0].id.clone();
        app.persist_note_by_id(&slot_id, "Slot\n![s](images/img-slot.png)");

        let void_note_1 = app
            .store
            .create_ephemeral("Void 1\n![v1](images/img-void-one.png)")
            .unwrap();
        let void_note_2 = app
            .store
            .create_ephemeral("Void 2\n![v2](images/img-void-two.png)")
            .unwrap();
        app.store.delete_to_void(&void_note_1.id).unwrap();
        app.store.delete_to_void(&void_note_2.id).unwrap();
        app.void_notes_cache = app.store.list_void().unwrap();

        // Remove `img-undo.png` from the active note -> protected for Cmd+Z undo.
        let undo_start = eph_text.find("![u]").unwrap();
        let undo_end = undo_start + "![u](images/img-undo.png)".len();
        app.remove_image_in_pane(false, undo_start..undo_end, 1.0);
        assert!(!app.ephemeral[0].content.contains("img-undo.png"));

        // While an image import is in flight, orphan GC does nothing.
        app.pending_image_imports = 1;
        assert_eq!(app.cleanup_orphan_images(), 0);
        assert!(p_orphan.exists());
        app.pending_image_imports = 0;

        // Running GC deletes ONLY `img-orphan.png`.
        assert_eq!(app.cleanup_orphan_images(), 1);
        assert!(!p_orphan.exists());
        assert!(p_eph.exists());
        assert!(p_slot.exists());
        assert!(p_void_one.exists());
        assert!(p_void_two.exists());
        assert!(p_undo.exists());
        assert!(p_tmp.exists());

        // Destroying Void note 1 cleans up `img-void-one.png` while preserving everything else.
        app.destroy_void_note(&void_note_1.id, 2.0);
        assert!(!p_void_one.exists());
        assert!(p_void_two.exists());
        assert!(p_eph.exists());
        assert!(p_slot.exists());
        assert!(p_undo.exists());

        // Emptying Void cleans up `img-void-two.png` while still preserving undo-protected image.
        app.empty_void_all(3.0);
        assert!(!p_void_two.exists());
        assert!(p_eph.exists());
        assert!(p_slot.exists());
        assert!(p_undo.exists());

        // Startup GC (`from_store`) cleans up images no longer referenced anywhere (including
        // `img-undo.png` across sessions) while keeping ephemeral and slotted images.
        drop(app);
        let p_startup_orphan = write_img("img-startup-orphan.png");
        let store2 = NoteStore::open(&db_path).unwrap();
        let _app2 = RustNotesApp::from_store(
            store2,
            AppLaunchConfig {
                data_dir: dir.clone(),
                custom_data_dir: None,
                demo: false,
                debug: false,
                auto_update_check: false,
                exit_after_ms: None,
                ipc_rx: None,
            },
        )
        .unwrap();
        assert!(!p_startup_orphan.exists());
        assert!(!p_undo.exists());
        assert!(p_eph.exists());
        assert!(p_slot.exists());
        assert!(p_tmp.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lightbox_renders_error_states_for_missing_and_corrupt_images_without_upscaling() {
        let mut app = test_app();
        let id = app.ephemeral[0].id.clone();
        let note_text = "Inspect:\n![shot](images/lightbox-check.png)\n";
        let md_start = note_text.find("![").unwrap();
        let md_end = note_text.find(".png)").unwrap() + ".png)".len();
        app.persist_note_by_id(&id, note_text);
        app.sync_panes_to_notes();

        let img_dir = app.data_dir.join(IMAGES_DIR_NAME);
        std::fs::create_dir_all(&img_dir).unwrap();
        let img_path = img_dir.join("lightbox-check.png");

        app.open_image_lightbox(LightboxImage {
            path: img_path.clone(),
            alt: "shot".into(),
            is_secondary: false,
            markdown_range: md_start..md_end,
        });

        let mut rt = test_runtime(app);
        rt.enable_key_warnings();
        rt.frame(0.1);

        // 1. Missing image on disk -> centered error panel with Retry & Remove.
        assert!(rt.find("image-lightbox-panel").is_some());
        assert!(rt.find("lightbox-error").is_some());
        assert!(rt.find("lightbox-error-retry").is_some());
        assert!(rt.find("lightbox-error-remove").is_some());
        assert!(rt.find("image-lightbox-surface").is_none());

        rt.click("lightbox-error-retry");
        rt.frame(0.15);
        assert_eq!(
            rt.state.toast.as_ref().map(|(m, _)| m.as_str()),
            Some("Image still missing")
        );

        // 2. Corrupt file on disk -> decode error renders `lightbox-error` without panic.
        let (rx, ry) = rt
            .find("lightbox-error-retry")
            .expect("missing retry button center");
        std::fs::write(&img_path, b"corrupt-bytes").unwrap();
        primary_click_at(&mut rt, rx, ry);
        assert_eq!(
            rt.state.toast.as_ref().map(|(m, _)| m.as_str()),
            Some("Retrying image…")
        );
        let _ = rt.state.images.load_full(&img_path, 2.0).wait();
        rt.update(|_, _| {});
        rt.frame(0.2);
        assert!(rt.find("lightbox-error").is_some());
        assert!(rt.find("lightbox-error-retry").is_some());
        assert!(rt.find("image-lightbox-surface").is_none());

        // 3. Valid small PNG (160x100) -> recovers and renders at crisp 1:1 (160x100) in Fit mode
        // without soft upscaling past native pixels; zooming in and pressing toggle returns to Fit/1:1.
        rt.state.toast = None;
        let png = encode_rgba_to_png(160, 100, &vec![180u8; 160 * 100 * 4]);
        std::fs::write(&img_path, &png).unwrap();
        rt.click("lightbox-error-retry");
        rt.frame(0.25);
        assert_eq!(
            rt.state.toast.as_ref().map(|(m, _)| m.as_str()),
            Some("Retrying image…")
        );
        assert_eq!(
            rt.state.images.load_full(&img_path, 2.0).wait().unwrap(),
            [160, 100]
        );
        rt.update(|_, _| {});
        rt.frame(0.3);

        assert!(rt.find("lightbox-error").is_none());
        let surface = element_info(&rt, "image-lightbox-surface");
        assert_eq!(surface.rect[2].round(), 160.0);
        assert_eq!(surface.rect[3].round(), 100.0);

        rt.click("lightbox-zoom-in");
        rt.frame(0.32);
        let zoomed_surface = element_info(&rt, "image-lightbox-surface");
        assert!(zoomed_surface.rect[2] > 160.0);

        rt.click("lightbox-zoom-mode");
        rt.frame(0.35);
        let actual_surface = element_info(&rt, "image-lightbox-surface");
        assert_eq!(actual_surface.rect[2].round(), 160.0);
        assert_eq!(actual_surface.rect[3].round(), 100.0);

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }

    #[test]
    fn per_note_undo_and_redo_survive_note_switches_via_cmd_brackets() {
        let mut app = test_app();
        let note_a_id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&note_a_id, "Alpha");
        app.sync_panes_to_notes();

        let mut rt = test_runtime(app);
        rt.enable_key_warnings();
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.1);

        // Type into Note A
        rt.key(KeyEvent {
            key: Key::Text(" beta".into()),
            mods: Mods::default(),
        });
        rt.frame(0.2);
        assert_eq!(rt.state.current_ephemeral().id, note_a_id);
        assert_eq!(rt.state.current_ephemeral().content, "Alpha beta");
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);

        // Cmd+[ steps to a new Note B
        rt.key(KeyEvent {
            key: Key::Command('['),
            mods: Mods::CMD,
        });
        rt.frame(0.3);
        let note_b_id = rt.state.current_ephemeral().id.clone();
        assert_ne!(note_b_id, note_a_id);
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);

        // Type into Note B
        rt.key(KeyEvent {
            key: Key::Text("Note B body".into()),
            mods: Mods::default(),
        });
        rt.frame(0.4);
        assert_eq!(rt.state.current_ephemeral().content, "Note B body");

        // Cmd+] switches back to Note A -> focus preserved, undo & redo still work
        rt.key(KeyEvent {
            key: Key::Command(']'),
            mods: Mods::CMD,
        });
        rt.frame(0.5);
        assert_eq!(rt.state.current_ephemeral().id, note_a_id);
        assert_eq!(rt.state.current_ephemeral().content, "Alpha beta");
        assert!(element_info(&rt, PRIMARY_EDITOR_KEY).focused);

        // Cmd+Z undoes Note A's edit
        rt.key(KeyEvent {
            key: Key::Text("z".into()),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(0.6);
        assert_eq!(rt.state.current_ephemeral().id, note_a_id);
        assert_eq!(rt.state.current_ephemeral().content, "Alpha");

        // Cmd+Shift+Z redoes Note A's edit
        rt.key(KeyEvent {
            key: Key::Text("z".into()),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(0.7);
        assert_eq!(rt.state.current_ephemeral().id, note_a_id);
        assert_eq!(rt.state.current_ephemeral().content, "Alpha beta");

        // Switching back to Note B via Cmd+[ still preserves Note B's undo stack too
        rt.key(KeyEvent {
            key: Key::Command('['),
            mods: Mods::CMD,
        });
        rt.frame(0.8);
        assert_eq!(rt.state.current_ephemeral().id, note_b_id);
        rt.key(KeyEvent {
            key: Key::Text("z".into()),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(0.9);
        assert_eq!(rt.state.current_ephemeral().content, "");

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }

    #[test]
    fn saved_edits_lru_cache_is_bounded_to_64_notes() {
        let mut app = test_app();
        let total = crate::ui::editor::MAX_SAVED_NOTE_EDITS + 16;
        let mut ids = Vec::with_capacity(total);
        ids.push(app.ephemeral[0].id.clone());
        app.persist_note_by_id(&ids[0], "Note 0");
        for i in 1..total {
            let n = app.store.create_ephemeral(&format!("Note {i}")).unwrap();
            ids.push(n.id);
        }
        app.reload_notes();

        // Visit and record an edit on every note in order.
        for (i, id) in ids.iter().enumerate() {
            app.open_note_by_id(id);
            let updated = format!("Note {i} edited");
            let end = updated.len();
            app.apply_pane_content_edit(false, updated, end);
            assert!(
                app.primary_pane.saved_edits_len() <= crate::ui::editor::MAX_SAVED_NOTE_EDITS,
                "saved_edits exceeded LRU cap at step {i}"
            );
        }
        assert_eq!(
            app.primary_pane.saved_edits_len(),
            crate::ui::editor::MAX_SAVED_NOTE_EDITS
        );

        // Most recently stashed note (total - 2) still has its undo history.
        let recent_id = ids[total - 2].clone();
        app.open_note_by_id(&recent_id);
        assert_eq!(app.primary_pane.edit.text, format!("Note {} edited", total - 2));
        app.primary_pane.edit.undo();
        assert_eq!(app.primary_pane.edit.text, format!("Note {}", total - 2));

        // Oldest note (ids[0]) was evicted -> cleanly reloads fresh text with no stale undo.
        app.open_note_by_id(&ids[0]);
        assert_eq!(app.primary_pane.edit.text, "Note 0 edited");
        app.primary_pane.edit.undo();
        assert_eq!(app.primary_pane.edit.text, "Note 0 edited");

        let _ = std::fs::remove_dir_all(&app.data_dir);
    }

    #[test]
    fn external_db_or_sync_change_invalidates_stale_saved_edit() {
        let mut app = test_app();
        let note_a_id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&note_a_id, "Start");
        let note_b = app.store.create_ephemeral("Other note").unwrap();
        app.reload_notes();

        // Edit Note A locally so it has an undo step, then switch to Note B (stashing Note A).
        app.open_note_by_id(&note_a_id);
        app.apply_pane_content_edit(false, "Start local".into(), "Start local".len());
        app.open_note_by_id(&note_b.id);

        // Simulate an external DB/sync update modifying Note A while Note B is active.
        app.store
            .update_note_content(&note_a_id, "Remote sync value")
            .unwrap();
        app.reload_notes();

        // Switch back to Note A: external content must win and stale undo must be discarded.
        app.open_note_by_id(&note_a_id);
        assert_eq!(app.primary_pane.edit.text, "Remote sync value");
        app.primary_pane.edit.undo();
        assert_eq!(app.primary_pane.edit.text, "Remote sync value");

        let _ = std::fs::remove_dir_all(&app.data_dir);
    }

    #[test]
    fn app_backup_restore_preserves_notes_images_and_rejects_corrupt_safely() {
        let dir = std::env::temp_dir().join(format!(
            "rustnotes-app-backup-test-{}",
            uuid::Uuid::new_v4()
        ));
        let mut app = RustNotesApp::new(AppLaunchConfig {
            data_dir: dir.clone(),
            custom_data_dir: None,
            demo: false,
            debug: false,
            auto_update_check: false,
            exit_after_ms: None,
            ipc_rx: None,
        })
        .unwrap();
        let png = encode_rgba_to_png(16, 12, &vec![180u8; 16 * 12 * 4]);
        let rel = save_image_bytes(&app.data_dir, &png, "png").unwrap();
        let img_path = crate::storage::resolve_image_path(&app.data_dir, &rel).unwrap();
        let id = app.ephemeral[0].id.clone();
        let original_text = format!("Important Note\n![shot]({rel})");
        app.persist_note_by_id(&id, &original_text);
        app.backup_now(1.0);

        let backups = list_backups(&app.data_dir.join("backups")).unwrap();
        assert_eq!(backups.len(), 1);
        let valid_backup = backups[0].path.clone();

        // Corrupt backup must fail without closing or harming live DB
        let corrupt = app.data_dir.join("corrupt.db");
        std::fs::write(&corrupt, b"corrupt-not-sqlite").unwrap();
        app.restore_backup_path(&corrupt, 2.0);
        assert!(app.ephemeral.iter().any(|n| n.content == original_text));

        // Mutate live note, remove image, probe dimensions (caching None), then restore
        app.persist_note_by_id(&id, "Mutated text");
        std::fs::remove_file(&img_path).unwrap();
        assert_eq!(app.images.probe_dimensions(&img_path), None);

        app.restore_backup_path(&valid_backup, 3.0);
        assert!(app.ephemeral.iter().any(|n| n.content == original_text));
        assert!(img_path.exists());
        assert_eq!(std::fs::read(&img_path).unwrap(), png);
        // Image cache was invalidated so probe_dimensions sees the restored image
        assert_eq!(app.images.probe_dimensions(&img_path), Some((16, 12)));

        let _ = std::fs::remove_dir_all(&app.data_dir);
    }

    #[test]
    fn app_export_all_zip_includes_ephemeral_slotted_void_manifest_and_images() {
        let mut app = test_app();
        let png = encode_rgba_to_png(8, 8, &vec![90u8; 8 * 8 * 4]);
        let rel = save_image_bytes(&app.data_dir, &png, "png").unwrap();

        let eph_id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&eph_id, &format!("Ephemeral body\n![pic]({rel})"));
        let slot_id = app.slotted[0].id.clone();
        app.persist_note_by_id(&slot_id, "Slotted body");
        let void_note = app.store.create_ephemeral("Void body").unwrap();
        app.reload_notes();
        app.delete_ephemeral_note(&void_note.id);

        app.export_all_zip(1.0);
        let exports_dir = app.data_dir.join("exports");
        let zip_path = std::fs::read_dir(&exports_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .find(|p| p.extension().and_then(|x| x.to_str()) == Some("zip"))
            .expect("expected exported zip file");

        let file = std::fs::File::open(&zip_path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let (mut has_eph, mut has_slot, mut has_void, mut has_img, mut has_manifest) =
            (false, false, false, false, false);
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut buf).unwrap();
            if name == rel && buf == png {
                has_img = true;
            }
            if name == "manifest.json" {
                let v: serde_json::Value = serde_json::from_slice(&buf).unwrap();
                has_manifest = v["counts"]["void"] == 1 && v["counts"]["images"] == 1;
            }
            if let Ok(txt) = std::str::from_utf8(&buf) {
                if txt.contains("Ephemeral body") {
                    has_eph = true;
                }
                if txt.contains("Slotted body") {
                    has_slot = true;
                }
                if txt.contains("Void body") {
                    has_void = true;
                }
            }
        }
        assert!(has_eph && has_slot && has_void && has_img && has_manifest);

        let _ = std::fs::remove_dir_all(&app.data_dir);
    }

    #[test]
    fn builtin_scenes_respect_system_dark_and_light_modes() {
        for scene_fn in [scene_bullets, scene_math, scene_image, scene_settings, scene_search, scene_void] {
            let mut app = test_app();
            scene_fn(&mut app);
            assert_eq!(app.settings.color_mode, ColorMode::System);
            assert_eq!(app.active_theme(true).name, "Shadow Moss");
            assert!(app.active_theme(true).is_dark_theme);
            assert_eq!(app.active_theme(false).name, "Paper Cream");
            assert!(!app.active_theme(false).is_dark_theme);
        }
    }

    #[test]
    fn modals_hide_chrome_and_fit_inside_compact_420x280_window() {
        let make_rt = |app: RustNotesApp| {
            let spec = AppSpec {
                fonts: crate::ui::fonts::APP_FONTS,
                families: crate::ui::fonts::APP_FAMILIES,
                poll: Some(poll),
                ..AppSpec::without_init("RustNotes", (420.0, 280.0), view)
            };
            let mut rt = App::new(spec)
                .with_state(app)
                .on_key_capture(on_key_capture)
                .on_modifiers(on_modifiers)
                .headless_runtime((420.0, 280.0), Env { system_dark: true, scale: 2.0 });
            rt.frame(0.0);
            rt
        };

        // Settings modal at 420x280: chrome hidden, single-row tab strip <= 32px, panel inside window
        let mut settings_app = test_app();
        scene_settings(&mut settings_app);
        let rt = make_rt(settings_app);
        assert!(rt.find("top-chrome-bar").is_none());
        assert!(rt.find("bottom-chrome-bar").is_none());
        let panel = element_info(&rt, "settings-modal-panel");
        assert!(panel.rect[0] >= 8.0 && panel.rect[0] + panel.rect[2] <= 420.0);
        assert!(panel.rect[1] >= 8.0 && panel.rect[1] + panel.rect[3] <= 280.0);
        let tabs_strip = element_info(&rt, "settings-tabs-strip");
        assert!(
            tabs_strip.rect[3] <= 32.0,
            "settings tab strip height {} must remain single-row (<= 32px)",
            tabs_strip.rect[3]
        );

        // Search modal at 420x280: chrome hidden, panel inside window
        let mut search_app = test_app();
        scene_search(&mut search_app);
        let rt = make_rt(search_app);
        assert!(rt.find("top-chrome-bar").is_none());
        assert!(rt.find("bottom-chrome-bar").is_none());
        let sp = element_info(&rt, "search-pane-modal");
        assert!(sp.rect[0] >= 8.0 && sp.rect[0] + sp.rect[2] <= 420.0);
        assert!(sp.rect[1] >= 8.0 && sp.rect[1] + sp.rect[3] <= 280.0);

        // Void modal at 420x280: chrome hidden, empty state mounted & panel inside window
        let mut void_app = test_app();
        scene_void(&mut void_app);
        let rt = make_rt(void_app);
        assert!(rt.find("top-chrome-bar").is_none());
        assert!(rt.find("bottom-chrome-bar").is_none());
        assert!(rt.find("void-empty-state").is_some());
        let vp = element_info(&rt, "void-modal-panel");
        assert!(vp.rect[0] >= 8.0 && vp.rect[0] + vp.rect[2] <= 420.0);
        assert!(vp.rect[1] >= 8.0 && vp.rect[1] + vp.rect[3] <= 280.0);
    }

    #[test]
    fn find_bar_and_replace_row_fit_cleanly_inside_420x280_window() {
        let mut app = test_app();
        scene_bullets(&mut app);
        app.find_bar.open_bar(Some("her".into()));
        app.find_bar.show_replace = true;
        app.recompute_find_matches();

        let spec = AppSpec {
            fonts: crate::ui::fonts::APP_FONTS,
            families: crate::ui::fonts::APP_FAMILIES,
            poll: Some(poll),
            ..AppSpec::without_init("RustNotes", (420.0, 280.0), view)
        };
        let mut rt = App::new(spec)
            .with_state(app)
            .on_key_capture(on_key_capture)
            .on_modifiers(on_modifiers)
            .headless_runtime((420.0, 280.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.0);

        let bar = element_info(&rt, "find-bar-root");
        assert!(bar.rect[0] >= 0.0 && bar.rect[0] + bar.rect[2] <= 420.5);
        assert!(bar.rect[1] + bar.rect[3] <= 280.5);

        let row1_keys = [
            "find-toggle-replace",
            FIND_INPUT_KEY,
            "find-case",
            "find-mode",
            "find-prev",
            "find-next",
            "find-done",
        ];
        let rects: Vec<[f32; 4]> = row1_keys.iter().map(|k| element_info(&rt, k).rect).collect();
        for (k, r) in row1_keys.iter().zip(&rects) {
            assert!(
                r[0] >= 0.0 && r[0] + r[2] <= 420.5,
                "{k} rect {:?} overflows 420px window",
                r
            );
        }
        for pair in rects.windows(2) {
            assert!(
                pair[0][0] + pair[0][2] <= pair[1][0] + 0.5,
                "find bar row 1 controls must not overlap: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn non_overlapping_chrome_multi_image_lightbox_and_missing_copy_path() {
        let mut app = test_app();
        let png1 = encode_rgba_to_png(80, 50, &vec![100u8; 80 * 50 * 4]);
        let png2 = encode_rgba_to_png(80, 50, &vec![140u8; 80 * 50 * 4]);
        let rel1 = save_image_bytes(&app.data_dir, &png1, "png").unwrap();
        let rel2 = save_image_bytes(&app.data_dir, &png2, "png").unwrap();
        let p1 = crate::storage::resolve_image_path(&app.data_dir, &rel1).unwrap();
        let p2 = crate::storage::resolve_image_path(&app.data_dir, &rel2).unwrap();
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(
            &id,
            &format!("Gallery\n![First]({rel1})\n![Second]({rel2})\n![Gone](images/missing-404.png)"),
        );
        app.sync_panes_to_notes();

        let _ = app.images.get_or_load(&p1, 2.0).wait();
        let _ = app.images.get_or_load(&p2, 2.0).wait();

        let mut rt = test_runtime(app);
        rt.enable_key_warnings();
        rt.frame(0.1);

        // Non-overlapping chrome bars strictly bracket workspace-viewport
        let top = element_info(&rt, "top-chrome-bar");
        let vp = element_info(&rt, "workspace-viewport");
        let bot = element_info(&rt, "bottom-chrome-bar");
        assert!(top.rect[1] + top.rect[3] <= vp.rect[1] + 0.5);
        assert!(vp.rect[1] + vp.rect[3] <= bot.rect[1] + 0.5);
        assert_eq!(rt.state.active_note_image_count(), 3);

        // Missing image card exposes Copy Path action
        assert!(rt.find("img-missing-copy-path-primary-2").is_some());
        rt.click("img-missing-copy-path-primary-2");
        rt.frame(0.15);
        assert_eq!(
            rt.state.toast.as_ref().map(|(m, _)| m.as_str()),
            Some("Copied image path")
        );

        // Inline Expand button opens lightbox with Prev/Next navigation and zoom controls
        rt.click("img-expand-primary-0");
        rt.frame(0.2);
        assert!(rt.find("image-lightbox-panel").is_some());
        assert!(rt.find("lightbox-zoom-in").is_some());
        assert!(rt.find("lightbox-zoom-out").is_some());
        assert!(rt.find("lightbox-prev").is_some());
        assert!(rt.find("lightbox-next").is_some());
        assert_eq!(rt.state.lightbox_position(), Some((0, 3)));

        rt.click("lightbox-next");
        rt.frame(0.25);
        assert_eq!(rt.state.lightbox_position(), Some((1, 3)));
        assert_eq!(
            rt.state.lightbox_image.as_ref().map(|l| l.alt.as_str()),
            Some("Second")
        );

        rt.click("lightbox-prev");
        rt.frame(0.3);
        assert_eq!(rt.state.lightbox_position(), Some((0, 3)));

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }

    #[test]
    fn settings_overflow_chevron_void_light_mode_and_split_active_pill() {
        // 1. Narrow settings window exposes right-edge overflow chevron and cycles tabs
        let mut app = test_app();
        app.open_settings();
        app.settings_ui.tab = SettingsTab::Appearance;
        let spec = AppSpec {
            fonts: crate::ui::fonts::APP_FONTS,
            families: crate::ui::fonts::APP_FAMILIES,
            poll: Some(poll),
            ..AppSpec::without_init("RustNotes", (420.0, 280.0), view)
        };
        let mut rt = App::new(spec)
            .with_state(app)
            .on_key_capture(on_key_capture)
            .on_modifiers(on_modifiers)
            .headless_runtime((420.0, 280.0), Env { system_dark: false, scale: 2.0 });
        rt.frame(0.05);
        assert!(rt.find("settings-tabs-next").is_some());
        let elems_420 = rt.elements();
        let sb_thumb = elems_420
            .iter()
            .find(|e| e.key.as_deref() == Some("settings-scroll-sb-thumb"))
            .expect("settings scrollbar thumb mounted");
        assert!(
            sb_thumb.rect[2] >= 4.0 && sb_thumb.rect[3] >= 24.0,
            "overflowing 420x280 Settings must show visible scrollbar thumb, got {:?}",
            sb_thumb.rect
        );
        let strip = elems_420
            .iter()
            .find(|e| e.key.as_deref() == Some("settings-tabs-strip"))
            .expect("settings-tabs-strip mounted");
        let kw_tab = elems_420
            .iter()
            .find(|e| e.key.as_deref() == Some("settings-tab-Keywords"))
            .expect("settings-tab-Keywords mounted");
        assert!(
            kw_tab.rect[0] + kw_tab.rect[2] <= strip.rect[0] + strip.rect[2] + 1.0,
            "Keywords tab {:?} must fit inside compact tab strip {:?} without mid-word clipping",
            kw_tab.rect,
            strip.rect
        );
        rt.click("settings-tabs-next");
        rt.frame(0.1);
        assert_eq!(rt.state.settings_ui.tab, SettingsTab::Editor);
        // Stepping forward to Shortcuts reveals the tab inside settings-tabs-strip
        for _ in 0..3 {
            rt.click("settings-tabs-next");
            rt.frame(0.15);
        }
        assert_eq!(rt.state.settings_ui.tab, SettingsTab::Shortcuts);
        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);

        // 2. Void modal renders cleanly in light mode with dialog + backdrop labels
        let mut app2 = test_app();
        app2.settings.color_mode = ColorMode::Light;
        app2.open_void_modal();
        let spec2 = AppSpec {
            fonts: crate::ui::fonts::APP_FONTS,
            families: crate::ui::fonts::APP_FAMILIES,
            poll: Some(poll),
            ..AppSpec::without_init("RustNotes", (960.0, 680.0), view)
        };
        let mut rt2 = App::new(spec2)
            .with_state(app2)
            .on_key_capture(on_key_capture)
            .on_modifiers(on_modifiers)
            .headless_runtime((960.0, 680.0), Env { system_dark: false, scale: 2.0 });
        rt2.frame(0.05);
        assert!(rt2.find("void-modal-panel").is_some());
        assert!(rt2.find("void-close-btn").is_some());
        let _ = std::fs::remove_dir_all(&rt2.state.data_dir);
    }

    #[test]
    fn a11y_hit_targets_at_420x280_meet_24pt_minimum() {
        let mut app = test_app();
        app.store.create_ephemeral("Alpha search test").unwrap();
        app.reload_notes();
        app.find_bar.open_bar(Some("alpha".into()));
        let spec = AppSpec {
            fonts: crate::ui::fonts::APP_FONTS,
            families: crate::ui::fonts::APP_FAMILIES,
            poll: Some(poll),
            ..AppSpec::without_init("RustNotes", (420.0, 280.0), view)
        };
        let mut rt = App::new(spec)
            .with_state(app)
            .on_key_capture(on_key_capture)
            .on_modifiers(on_modifiers)
            .headless_runtime((420.0, 280.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.05);

        let elems = rt.elements();
        for key in ["find-toggle-replace", "find-prev", "find-next", "find-case"] {
            let el = elems
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("{key} must be mounted"));
            assert!(
                el.rect[2] >= 23.9 && el.rect[3] >= 23.9,
                "{key} hit target {}x{} < 24x24 pt",
                el.rect[2],
                el.rect[3]
            );
            assert!(
                el.rect[0] + el.rect[2] <= 420.5,
                "{key} right edge {} overflows 420pt window",
                el.rect[0] + el.rect[2]
            );
        }

        // Open Search pane and verify row delete `×` hit target is >= 24x24 pt
        rt.update(|s, _| {
            s.find_bar.close();
            s.search_pane.open_pane(false);
        });
        rt.frame(0.1);
        let search_elems = rt.elements();
        let del_btn = search_elems
            .iter()
            .find(|e| e.key.as_deref().is_some_and(|k| k.starts_with("search-del-")))
            .expect("search row delete button mounted");
        assert!(
            del_btn.rect[2] >= 23.9 && del_btn.rect[3] >= 23.9,
            "search delete button {}x{} < 24x24 pt",
            del_btn.rect[2],
            del_btn.rect[3]
        );
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }

    #[test]
    fn issue16_relocate_undo_420px_card_geometry_and_multi_image_nav() {
        // 1. Relocate missing image replaces markdown range in one undoable edit
        let mut app = test_app();
        let note_id = app.ephemeral[0].id.clone();
        let orig = "Header\n![Architecture Diagram](images/missing-404.png)\nFooter";
        app.persist_note_by_id(&note_id, orig);
        app.sync_panes_to_notes();

        std::fs::create_dir_all(&app.data_dir).unwrap();
        let replacement_path = app.data_dir.join("replacement.png");
        let png = encode_rgba_to_png(160, 90, &vec![90u8; 160 * 90 * 4]);
        std::fs::write(&replacement_path, &png).unwrap();

        let md_start = orig.find("![").unwrap();
        let md_end = orig.find(".png)").unwrap() + ".png)".len();
        assert!(app.relink_image_in_pane(
            false,
            md_start..md_end,
            "Architecture Diagram",
            &replacement_path,
            1.0,
        ));
        let relinked = app.current_ephemeral().content.clone();
        assert!(relinked.contains("![Architecture Diagram](images/img-"));
        assert!(!relinked.contains("missing-404.png"));

        // Undo restores the original broken markdown link cleanly
        app.primary_pane.edit.undo();
        assert_eq!(app.primary_pane.edit.text, orig);

        // 2. 420x280 image scene has zero pillarbox bars and zero bottom clipping against bottom-chrome-bar
        let mut img_app = test_app();
        scene_image(&mut img_app);
        let spec = AppSpec {
            fonts: crate::ui::fonts::APP_FONTS,
            families: crate::ui::fonts::APP_FAMILIES,
            poll: Some(poll),
            ..AppSpec::without_init("RustNotes", (420.0, 280.0), view)
        };
        let mut rt = App::new(spec)
            .with_state(img_app)
            .on_key_capture(on_key_capture)
            .on_modifiers(on_modifiers)
            .headless_runtime((420.0, 280.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.05);
        for entry in rt.state.pane_lightbox_entries(false) {
            let _ = rt.state.images.get_or_load(&entry.path, 2.0).wait();
        }
        rt.update(|_, _| {});
        rt.frame(0.2);
        let card = element_info(&rt, "img-card-primary-0");
        let surface = element_info(&rt, "img-surface-primary-0");
        let bot_bar = element_info(&rt, "bottom-chrome-bar");
        // Image surface sits flush against left edge of card (no pillarbox wrap)
        assert!(rt.find("img-surface-wrap-primary-0").is_none());
        assert!((surface.rect[0] - card.rect[0]).abs() <= 2.0);
        // Card bottom stays cleanly above bottom-chrome-bar top
        assert!(
            card.rect[1] + card.rect[3] <= bot_bar.rect[1] + 0.5,
            "420x280 image card bottom {} clipped into bottom bar {}",
            card.rect[1] + card.rect[3],
            bot_bar.rect[1]
        );
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);

        // 3. Multi-image note exposes clickable "N images" pill, popover, and compact strip mode
        let mut multi_app = test_app();
        let m_id = multi_app.ephemeral[0].id.clone();
        let p1 = crate::storage::save_image_bytes(&multi_app.data_dir, &png, "png").unwrap();
        let p2 = crate::storage::save_image_bytes(&multi_app.data_dir, &png, "png").unwrap();
        multi_app.persist_note_by_id(
            &m_id,
            &format!("# Gallery\n![One]({p1})\n![Two]({p2})\n![Broken](images/absent.png)"),
        );
        multi_app.sync_panes_to_notes();
        let mut rt_m = test_runtime(multi_app);
        rt_m.frame(0.05);
        assert!(rt_m.find("img-missing-relocate-primary-2").is_some());
        assert!(rt_m.find("bot-images-pill").is_some());
        rt_m.click("bot-images-pill");
        rt_m.frame(0.1);
        assert!(rt_m.find("image-nav-popover").is_some());
        assert!(rt_m.find("image-nav-jump-0").is_some());
        rt_m.click("image-nav-compact-toggle");
        rt_m.frame(0.8);
        assert!(rt_m.state.compact_inline_images);
        let compact_card = element_info(&rt_m, "img-card-primary-0");
        assert!(
            (compact_card.rect[3] - 46.0).abs() <= 1.0,
            "expected compact strip height 46pt, got {}",
            compact_card.rect[3]
        );
        assert!(rt_m.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt_m.live_only_warnings().is_empty());
        assert!(rt_m.portal_warnings().is_empty());
        let _ = std::fs::remove_dir_all(&rt_m.state.data_dir);
        let _ = std::fs::remove_dir_all(&app.data_dir);
    }

    #[test]
    fn issue17_platform_chrome_gutter_shortcuts_and_split_slot_badge() {
        // 1. Without macOS titlebar inset (Linux/Windows default), top chrome uses 12px left padding
        let mut app = test_app();
        app.settings.split_screen = true;
        let spec = AppSpec {
            fonts: crate::ui::fonts::APP_FONTS,
            families: crate::ui::fonts::APP_FAMILIES,
            poll: Some(poll),
            ..AppSpec::without_init("RustNotes", (420.0, 280.0), view)
        };
        let mut rt = App::new(spec)
            .with_state(app)
            .on_key_capture(on_key_capture)
            .on_modifiers(on_modifiers)
            .headless_runtime((420.0, 280.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.05);

        let space_btn = element_info(&rt, "top-btn-space");
        if cfg!(target_os = "macos") {
            assert!(
                space_btn.rect[0] >= 70.0,
                "macOS top-btn-space x={} should preserve traffic-light gutter",
                space_btn.rect[0]
            );
        } else {
            assert!(
                space_btn.rect[0] <= 16.0,
                "non-macOS top-btn-space x={} should use compact 12px padding, not 86px gutter",
                space_btn.rect[0]
            );
        }
        // 2. Split screen mounts primary and secondary slot badges inside their panes
        assert!(rt.find("split-eph-badge").is_some());
        assert!(rt.find("split-slot-badge").is_some());

        // 3. Cross-platform shortcut label helper matches host platform
        let formatted = crate::ui::format_shortcut("F");
        if cfg!(target_os = "macos") {
            assert_eq!(formatted, "Cmd+F");
        } else {
            assert_eq!(formatted, "Ctrl+F");
        }
        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }

    #[test]
    fn editing_notes_hides_chrome_controls_and_pointer_move_reveals_them() {
        let mut app = test_app();
        app.viewing_slotted = true;
        app.sync_panes_to_notes();

        let spec = AppSpec {
            fonts: crate::ui::fonts::APP_FONTS,
            families: crate::ui::fonts::APP_FAMILIES,
            poll: Some(poll),
            ..AppSpec::without_init("RustNotes", (480.0, 560.0), view)
        };
        let mut rt = App::new(spec)
            .with_state(app)
            .titlebar(rune::Titlebar::new(36.0))
            .on_key_capture(on_key_capture)
            .on_modifiers(on_modifiers)
            .headless_runtime((480.0, 560.0), Env { system_dark: true, scale: 2.0 });
        rt.enable_key_warnings();
        rt.set_titlebar_inset(76.0);
        rt.frame(0.0);

        // Initially visible: top controls, bottom controls, and slot bar are all at full opacity
        assert!(!rt.state.chrome_hidden_while_editing);
        assert!(rt.presented("top-btn-search").is_some_and(|(_, op)| op > 0.99));
        assert!(rt.presented("top-chrome-bg").is_some_and(|(_, op)| op > 0.99));
        assert!(rt.presented("bot-btn-export").is_some_and(|(_, op)| op > 0.99));
        assert!(rt.presented("bottom-chrome-content").is_some_and(|(_, op)| op > 0.99));
        assert!(rt.presented("slot-bar-pill").is_some_and(|(_, op)| op > 0.99));
        let initial_space_x = element_info(&rt, "top-btn-space").rect[0];
        let initial_vp_rect = element_info(&rt, "workspace-viewport").rect;

        // Focus editor and start typing -> chrome fades to opacity 0 without moving workspace
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.1);
        rt.key(KeyEvent {
            key: Key::Text("Writing quietly".into()),
            mods: Mods::default(),
        });
        rt.frame(0.13);
        assert!(rt.state.chrome_hidden_while_editing);
        // Advance frames past the SNAPPY fade-out spring so opacity settles at 0.0
        for step in 2..=30 {
            rt.frame(0.1 + step as f64 * 0.03);
        }
        assert!(rt.state.chrome_hidden_while_editing);
        assert!(
            rt.presented("top-btn-search").is_some_and(|(_, op)| op < 0.01),
            "top bar buttons should be hidden (opacity 0) while editing: {:?}",
            rt.presented("top-btn-search")
        );
        assert!(
            rt.presented("top-chrome-bg").is_some_and(|(_, op)| op < 0.01),
            "top bar background/hairline should be hidden while editing"
        );
        assert!(
            rt.presented("bot-btn-export").is_some_and(|(_, op)| op < 0.01),
            "bottom bar buttons should be hidden (opacity 0) while editing"
        );
        assert!(
            rt.presented("bottom-chrome-content").is_some_and(|(_, op)| op < 0.01),
            "bottom bar background/hairline should be hidden while editing"
        );
        assert!(
            rt.presented("slot-bar-pill").is_some_and(|(_, op)| op < 0.01),
            "slot bar pill should be hidden (opacity 0) while editing"
        );
        // Workspace viewport must not shift when controls hide
        let hidden_vp_rect = element_info(&rt, "workspace-viewport").rect;
        assert_eq!(hidden_vp_rect, initial_vp_rect);
        // Outer hit-zone bars stay mounted at opacity 1 to capture hover and window drag
        assert!(rt.presented("top-chrome-bar").is_some_and(|(_, op)| op > 0.99));
        assert!(rt.presented("bottom-chrome-bar").is_some_and(|(_, op)| op > 0.99));

        // Moving the mouse around inside the editor keeps all chrome controls hidden
        rt.pointer_move(220.0, 220.0);
        rt.frame(1.2);
        rt.pointer_move(300.0, 300.0);
        rt.frame(1.25);
        assert!(rt.state.chrome_hidden_while_editing);
        assert!(rt.presented("top-btn-search").is_some_and(|(_, op)| op < 0.01));
        assert!(rt.presented("bot-btn-export").is_some_and(|(_, op)| op < 0.01));
        assert!(rt.presented("slot-bar-pill").is_some_and(|(_, op)| op < 0.01));

        // Hovering the top bar reveals the top controls without shifting horizontal gutter
        rt.pointer_move(200.0, 18.0);
        for step in 1..=30 {
            rt.frame(1.3 + step as f64 * 0.03);
        }
        assert!(rt.state.top_chrome_visible());
        assert!(rt.presented("top-btn-search").is_some_and(|(_, op)| op > 0.99));
        assert!(rt.presented("bot-btn-export").is_some_and(|(_, op)| op < 0.01));
        assert_eq!(element_info(&rt, "top-btn-space").rect[0], initial_space_x);

        // Moving pointer back into the note hides the top bar again
        rt.pointer_move(220.0, 220.0);
        for step in 1..=30 {
            rt.frame(2.3 + step as f64 * 0.03);
        }
        assert!(!rt.state.top_chrome_visible());
        assert!(rt.presented("top-btn-search").is_some_and(|(_, op)| op < 0.01));

        // Hovering the bottom chrome bar reveals bottom + slot bar and makes export clickable
        rt.pointer_move(450.0, 545.0);
        for step in 1..=30 {
            rt.frame(3.3 + step as f64 * 0.03);
        }
        assert!(rt.state.bottom_chrome_visible());
        assert!(rt.presented("bot-btn-export").is_some_and(|(_, op)| op > 0.99));
        assert!(rt.presented("slot-bar-pill").is_some_and(|(_, op)| op > 0.99));
        assert!(rt.presented("top-btn-search").is_some_and(|(_, op)| op < 0.01));

        // Typing while pointer stays parked on the bottom bar STILL hides chrome and ignores tiny jitter
        rt.key(KeyEvent {
            key: Key::Command('b'),
            mods: Mods::CMD,
        });
        rt.frame(4.3);
        assert!(rt.state.chrome_hidden_while_editing);
        assert!(!rt.state.bottom_chrome_visible());
        // Synthetic 0px / 1px move inside bottom bar must not falsely reveal
        rt.pointer_move(450.0, 545.0);
        rt.frame(4.33);
        rt.pointer_move(451.0, 545.0);
        rt.frame(4.36);
        assert!(!rt.state.bottom_chrome_visible());
        for step in 1..=30 {
            rt.frame(4.4 + step as f64 * 0.03);
        }
        assert!(rt.presented("bot-btn-export").is_some_and(|(_, op)| op < 0.01));

        // Deliberate move (>= 4pt) inside the bottom bar reveals it again
        rt.pointer_move(440.0, 545.0);
        for step in 1..=30 {
            rt.frame(5.4 + step as f64 * 0.03);
        }
        assert!(rt.state.bottom_chrome_visible());
        assert!(rt.presented("bot-btn-export").is_some_and(|(_, op)| op > 0.99));
        rt.click("bot-btn-export");
        rt.frame(6.4);
        assert!(rt.state.export_menu_open);

        // Clicking back into the editor and typing closes export menu and hides chrome
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(6.5);
        rt.key(KeyEvent {
            key: Key::Text("!".into()),
            mods: Mods::default(),
        });
        rt.frame(6.55);
        assert!(rt.state.chrome_hidden_while_editing);
        assert!(!rt.state.export_menu_open);

        assert!(rt.key_warnings().is_none_or(|w| w.is_empty()));
        assert!(rt.live_only_warnings().is_empty());
        assert!(rt.portal_warnings().is_empty());
        let _ = std::fs::remove_dir_all(&rt.state.data_dir);
    }
}
