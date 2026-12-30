pub mod app;
pub mod editor;
pub mod find_bar;
pub mod fonts;
pub mod paper;
pub mod scrollbar;
pub mod search_pane;
pub mod settings_ui;
pub mod slot_bar;
pub mod theme;
pub mod timer_view;
pub mod void_modal;

/// Primary command modifier label for user-facing shortcut hints (`Cmd` on macOS, `Ctrl` elsewhere).
pub const MOD_LABEL: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

/// Compact modifier prefix for dense hint bars (`⌘` on macOS, `Ctrl+` elsewhere).
pub const MOD_GLYPH: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl+"
};

/// Compact shift prefix for dense hint bars (`⇧` on macOS, `Shift+` elsewhere).
pub const SHIFT_GLYPH: &str = if cfg!(target_os = "macos") {
    "⇧"
} else {
    "Shift+"
};

/// Format a shortcut with the platform's primary command modifier (e.g. `Cmd+F` or `Ctrl+F`).
pub fn format_shortcut(keys: &str) -> String {
    format!("{MOD_LABEL}+{keys}")
}
