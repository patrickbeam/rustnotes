use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::note::KeywordKind;

pub const DEFAULT_FONT_FAMILY: &str = "Meslo LG M";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum NewNoteAfter {
    Always,
    Mins3,
    Mins30,
    Hour1,
    Day1,
    #[default]
    Never,
}

impl NewNoteAfter {
    pub fn duration(self) -> Option<Duration> {
        match self {
            Self::Always => Some(Duration::zero()),
            Self::Mins3 => Some(Duration::minutes(3)),
            Self::Mins30 => Some(Duration::minutes(30)),
            Self::Hour1 => Some(Duration::hours(1)),
            Self::Day1 => Some(Duration::days(1)),
            Self::Never => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ListStyle {
    #[default]
    Checkboxes,
    Bullets,
    Numbered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CheckedItemAction {
    #[default]
    StayInPlace,
    MoveToBottom,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ColorMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum PaperType {
    #[default]
    Blank,
    Lines,
    Dots,
    SmallGrid,
    LargeGrid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum PaperOpacity {
    #[default]
    Subtle,
    Clear,
    Bold,
}

impl PaperOpacity {
    pub const fn alpha(self) -> f32 {
        match self {
            Self::Subtle => 0.08,
            Self::Clear => 0.16,
            Self::Bold => 0.28,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
pub enum TextSize {
    Xs,
    S,
    #[default]
    M,
    L,
    Xl,
}

impl TextSize {
    pub const fn base_px(self) -> f32 {
        match self {
            Self::Xs => 12.0,
            Self::S => 14.0,
            Self::M => 16.0,
            Self::L => 19.0,
            Self::Xl => 23.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum AutoDeletePeriod {
    Today,
    Week1,
    Month1,
    Year1,
    #[default]
    Never,
}

impl AutoDeletePeriod {
    pub fn cutoff(self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Self::Today => Some(now - Duration::days(1)),
            Self::Week1 => Some(now - Duration::days(7)),
            Self::Month1 => Some(now - Duration::days(30)),
            Self::Year1 => Some(now - Duration::days(365)),
            Self::Never => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum VoidAutoEmpty {
    Days7,
    #[default]
    Days30,
    Days90,
    Never,
}

impl VoidAutoEmpty {
    pub fn cutoff(self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Self::Days7 => Some(now - Duration::days(7)),
            Self::Days30 => Some(now - Duration::days(30)),
            Self::Days90 => Some(now - Duration::days(90)),
            Self::Never => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum BackupInterval {
    Mins10,
    Mins30,
    #[default]
    Hour1,
    Hours3,
    Hours12,
    Day1,
    Days3,
    Week1,
    Month1,
    Never,
}

impl BackupInterval {
    pub fn duration(self) -> Option<Duration> {
        match self {
            Self::Mins10 => Some(Duration::minutes(10)),
            Self::Mins30 => Some(Duration::minutes(30)),
            Self::Hour1 => Some(Duration::hours(1)),
            Self::Hours3 => Some(Duration::hours(3)),
            Self::Hours12 => Some(Duration::hours(12)),
            Self::Day1 => Some(Duration::days(1)),
            Self::Days3 => Some(Duration::days(3)),
            Self::Week1 => Some(Duration::days(7)),
            Self::Month1 => Some(Duration::days(30)),
            Self::Never => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExportDestination {
    PlainText,
    Markdown,
    Pdf,
    Obsidian,
    Bear,
    CustomUrl,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeywordAliases {
    pub list: Vec<String>,
    pub math: Vec<String>,
    pub sum: Vec<String>,
    pub average: Vec<String>,
    pub count: Vec<String>,
    pub code: Vec<String>,
}

impl Default for KeywordAliases {
    fn default() -> Self {
        Self {
            list: vec!["list".into()],
            math: vec!["math".into()],
            sum: vec!["sum".into()],
            average: vec!["avg".into(), "average".into()],
            count: vec!["count".into()],
            code: vec!["code".into()],
        }
    }
}

impl KeywordAliases {
    pub fn aliases_for(&self, kind: KeywordKind) -> &[String] {
        match kind {
            KeywordKind::List => &self.list,
            KeywordKind::Math => &self.math,
            KeywordKind::Sum => &self.sum,
            KeywordKind::Average => &self.average,
            KeywordKind::Count => &self.count,
            KeywordKind::Code => &self.code,
        }
    }

    pub fn aliases_for_mut(&mut self, kind: KeywordKind) -> &mut Vec<String> {
        match kind {
            KeywordKind::List => &mut self.list,
            KeywordKind::Math => &mut self.math,
            KeywordKind::Sum => &mut self.sum,
            KeywordKind::Average => &mut self.average,
            KeywordKind::Count => &mut self.count,
            KeywordKind::Code => &mut self.code,
        }
    }

    pub fn primary_for(&self, kind: KeywordKind) -> Option<&str> {
        self.aliases_for(kind).first().map(String::as_str)
    }

    pub fn resolve(&self, token: &str) -> Option<KeywordKind> {
        let needle = token.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return None;
        }
        KeywordKind::ALL.into_iter().find(|&kind| {
            self.aliases_for(kind)
                .iter()
                .any(|alias| alias.trim().to_ascii_lowercase() == needle)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub start_with_new_note: bool,
    pub new_note_after: NewNoteAfter,
    pub restore_pin_state: bool,
    pub pinned: bool,
    pub hide_on_blur: bool,
    pub global_hotkey: String,
    pub window_width: f32,
    pub window_height: f32,

    pub use_slotted_as_main: bool,
    pub split_screen: bool,
    pub split_horizontally: bool,
    pub always_show_slot_bar: bool,
    pub enable_slot_number_shortcuts: bool,

    pub strip_leading_spaces_on_paste: bool,
    pub strip_list_numbers_on_paste: bool,
    pub strip_bullets_on_paste: bool,
    pub strip_markdown_on_paste: bool,
    pub strip_empty_lines_on_paste: bool,
    pub skip_keywords_on_copy: bool,
    pub copy_list_items_unchecked: bool,
    pub skip_checkboxes_and_bullets_on_copy: bool,
    pub shorten_long_links: bool,
    pub detect_and_highlight_links: bool,
    pub auto_checkboxes: bool,
    pub auto_bullets: bool,
    pub auto_numbered_lists: bool,
    pub default_code_language: String,
    pub code_dark_theme: String,
    pub code_light_theme: String,

    pub enable_keywords: bool,
    pub keyword_aliases: KeywordAliases,
    pub list_check_trigger: String,
    pub default_list_style: ListStyle,
    pub checked_item_action: CheckedItemAction,
    pub math_significant_digits: u8,
    pub math_thousands_separator: bool,
    pub math_ans_keyword: String,
    pub math_update_currency_daily: bool,
    pub math_primary_currency_symbol: String,
    pub math_primary_currency: String,
    pub math_secondary_currency: String,
    pub math_custom_rates: BTreeMap<String, f64>,

    pub light_theme: String,
    pub dark_theme: String,
    pub slotted_theme: Option<String>,
    pub color_mode: ColorMode,
    pub paper_type: PaperType,
    pub paper_opacity: PaperOpacity,
    pub slotted_paper_type: Option<PaperType>,
    pub font_family: String,
    pub text_size: TextSize,
    pub double_font_size: bool,
    pub translucent_mode: bool,
    pub translucency_opacity: f32,
    pub solid_bars_when_translucent: bool,
    pub show_note_count: bool,
    pub search_card_view: bool,

    pub auto_delete_unmodified: AutoDeletePeriod,
    pub void_auto_empty: VoidAutoEmpty,
    pub suppress_delete_warning: bool,
    pub backup_interval: BackupInterval,
    pub backups_to_keep: usize,

    pub pause_timer_on_quit: bool,
    pub timer_finish_notification: bool,
    pub timer_finish_fullscreen: bool,
    pub timer_finish_sound: bool,
    pub timer_alert_volume: f32,

    pub enable_extensions: bool,
    pub custom_extensions_dir: Option<String>,

    pub export_omit_keyword: bool,
    pub export_first_line_as_title: bool,
    pub quick_export_destination: Option<ExportDestination>,
    pub enabled_export_destinations: Vec<ExportDestination>,
    pub obsidian_vault: String,
    pub custom_export_url_scheme: String,

    pub privacy_allow_currency_rates: bool,
    pub privacy_allow_extension_updates: bool,
    pub privacy_allow_extension_network: bool,
    pub privacy_allow_update_checks: bool,
    pub privacy_allow_sync: bool,

    pub sync_server_url: String,
    pub sync_auth_token: String,
    pub sync_interval_secs: u32,
    pub sync_images: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            start_with_new_note: false,
            new_note_after: NewNoteAfter::Never,
            restore_pin_state: true,
            pinned: false,
            hide_on_blur: false,
            global_hotkey: "Alt+A".into(),
            window_width: 480.0,
            window_height: 560.0,

            use_slotted_as_main: false,
            split_screen: false,
            split_horizontally: true,
            always_show_slot_bar: true,
            enable_slot_number_shortcuts: true,

            strip_leading_spaces_on_paste: true,
            strip_list_numbers_on_paste: true,
            strip_bullets_on_paste: true,
            strip_markdown_on_paste: false,
            strip_empty_lines_on_paste: false,
            skip_keywords_on_copy: true,
            copy_list_items_unchecked: false,
            skip_checkboxes_and_bullets_on_copy: false,
            shorten_long_links: true,
            detect_and_highlight_links: true,
            auto_checkboxes: true,
            auto_bullets: true,
            auto_numbered_lists: true,
            default_code_language: "rs".into(),
            code_dark_theme: "Shadow Moss".into(),
            code_light_theme: "Paper Cream".into(),

            enable_keywords: true,
            keyword_aliases: KeywordAliases::default(),
            list_check_trigger: "/x".into(),
            default_list_style: ListStyle::Checkboxes,
            checked_item_action: CheckedItemAction::StayInPlace,
            math_significant_digits: 2,
            math_thousands_separator: true,
            math_ans_keyword: "ans".into(),
            math_update_currency_daily: true,
            math_primary_currency_symbol: "$".into(),
            math_primary_currency: "USD".into(),
            math_secondary_currency: "EUR".into(),
            math_custom_rates: BTreeMap::new(),

            light_theme: "Paper Cream".into(),
            dark_theme: "Shadow Moss".into(),
            slotted_theme: None,
            color_mode: ColorMode::System,
            paper_type: PaperType::Blank,
            paper_opacity: PaperOpacity::Subtle,
            slotted_paper_type: None,
            font_family: DEFAULT_FONT_FAMILY.into(),
            text_size: TextSize::M,
            double_font_size: false,
            translucent_mode: false,
            translucency_opacity: 0.85,
            solid_bars_when_translucent: false,
            show_note_count: true,
            search_card_view: false,

            auto_delete_unmodified: AutoDeletePeriod::Never,
            void_auto_empty: VoidAutoEmpty::Days30,
            suppress_delete_warning: false,
            backup_interval: BackupInterval::Hour1,
            backups_to_keep: 20,

            pause_timer_on_quit: true,
            timer_finish_notification: true,
            timer_finish_fullscreen: true,
            timer_finish_sound: true,
            timer_alert_volume: 0.7,

            enable_extensions: true,
            custom_extensions_dir: None,

            export_omit_keyword: true,
            export_first_line_as_title: true,
            quick_export_destination: None,
            enabled_export_destinations: vec![
                ExportDestination::PlainText,
                ExportDestination::Markdown,
                ExportDestination::Pdf,
                ExportDestination::Obsidian,
                ExportDestination::Bear,
                ExportDestination::CustomUrl,
            ],
            obsidian_vault: String::new(),
            custom_export_url_scheme: String::new(),

            privacy_allow_currency_rates: false,
            privacy_allow_extension_updates: false,
            privacy_allow_extension_network: false,
            privacy_allow_update_checks: false,
            privacy_allow_sync: false,

            sync_server_url: String::new(),
            sync_auth_token: String::new(),
            sync_interval_secs: 30,
            sync_images: true,
        }
    }
}

impl Settings {
    pub fn turn_everything_off(&mut self) {
        self.privacy_allow_currency_rates = false;
        self.privacy_allow_extension_updates = false;
        self.privacy_allow_extension_network = false;
        self.privacy_allow_update_checks = false;
        self.privacy_allow_sync = false;
    }

    pub fn effective_font_px(&self) -> f32 {
        let base = self.text_size.base_px();
        if self.double_font_size {
            base * 2.0
        } else {
            base
        }
    }

    pub fn increase_text_size(&mut self) {
        self.text_size = match self.text_size {
            TextSize::Xs => TextSize::S,
            TextSize::S => TextSize::M,
            TextSize::M => TextSize::L,
            TextSize::L | TextSize::Xl => TextSize::Xl,
        };
    }

    pub fn decrease_text_size(&mut self) {
        self.text_size = match self.text_size {
            TextSize::Xs | TextSize::S => TextSize::Xs,
            TextSize::M => TextSize::S,
            TextSize::L => TextSize::M,
            TextSize::Xl => TextSize::L,
        };
    }

    pub fn set_math_significant_digits(&mut self, digits: u8) {
        self.math_significant_digits = digits.min(7);
    }

    pub fn clamped_math_significant_digits(&self) -> u8 {
        self.math_significant_digits.min(7)
    }

    pub fn clamped_backups_to_keep(&self) -> usize {
        self.backups_to_keep.clamp(1, 100)
    }

    pub fn normalize(&mut self) {
        self.math_significant_digits = self.math_significant_digits.min(7);
        self.backups_to_keep = self.backups_to_keep.clamp(1, 100);
        self.translucency_opacity = self.translucency_opacity.clamp(0.2, 1.0);
        self.timer_alert_volume = self.timer_alert_volume.clamp(0.0, 1.0);
        let trimmed_font = self.font_family.trim();
        if trimmed_font.is_empty() {
            self.font_family = DEFAULT_FONT_FAMILY.into();
        } else if trimmed_font.len() != self.font_family.len() {
            self.font_family = trimmed_font.to_owned();
        }
        let trimmed_url = self.sync_server_url.trim().trim_end_matches('/');
        if trimmed_url.len() != self.sync_server_url.len() {
            self.sync_server_url = trimmed_url.to_owned();
        }
        let trimmed_tok = self.sync_auth_token.trim();
        if trimmed_tok.len() != self.sync_auth_token.len() {
            self.sync_auth_token = trimmed_tok.to_owned();
        }
        if self.sync_interval_secs > 0 {
            self.sync_interval_secs = self.sync_interval_secs.clamp(5, 3600);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_antinote_v2_spec() {
        let s = Settings::default();
        assert_eq!(s.global_hotkey, "Alt+A");
        assert_eq!(s.window_width, 480.0);
        assert_eq!(s.window_height, 560.0);
        assert!(s.strip_leading_spaces_on_paste);
        assert!(s.strip_list_numbers_on_paste);
        assert!(s.strip_bullets_on_paste);
        assert!(!s.strip_markdown_on_paste);
        assert!(!s.strip_empty_lines_on_paste);
        assert!(s.skip_keywords_on_copy);
        assert!(!s.copy_list_items_unchecked);
        assert!(!s.skip_checkboxes_and_bullets_on_copy);
        assert!(s.shorten_long_links);
        assert!(s.detect_and_highlight_links);
        assert!(s.auto_checkboxes);
        assert!(s.auto_bullets);
        assert!(s.auto_numbered_lists);
        assert_eq!(s.default_code_language, "rs");
        assert_eq!(s.code_dark_theme, "Shadow Moss");
        assert_eq!(s.code_light_theme, "Paper Cream");
        assert_eq!(s.keyword_aliases.primary_for(KeywordKind::Average), Some("avg"));
        assert_eq!(s.keyword_aliases.resolve("AVERAGE"), Some(KeywordKind::Average));
        assert_eq!(s.keyword_aliases.resolve("math"), Some(KeywordKind::Math));
        assert_eq!(s.list_check_trigger, "/x");
        assert_eq!(s.math_significant_digits, 2);
        assert_eq!(s.math_ans_keyword, "ans");
        assert_eq!(s.math_primary_currency_symbol, "$");
        assert_eq!(s.math_primary_currency, "USD");
        assert_eq!(s.math_secondary_currency, "EUR");
        assert_eq!(s.light_theme, "Paper Cream");
        assert_eq!(s.dark_theme, "Shadow Moss");
        assert_eq!(s.font_family, DEFAULT_FONT_FAMILY);
        assert_eq!(s.translucency_opacity, 0.85);
        assert_eq!(s.backups_to_keep, 20);
        assert_eq!(s.timer_alert_volume, 0.7);
        assert!(!s.privacy_allow_currency_rates);
        assert!(!s.privacy_allow_extension_updates);
        assert!(!s.privacy_allow_extension_network);
        assert!(!s.privacy_allow_update_checks);
        assert!(!s.privacy_allow_sync);
        assert!(s.sync_server_url.is_empty());
        assert!(s.sync_auth_token.is_empty());
        assert_eq!(s.sync_interval_secs, 30);
        assert!(s.sync_images);
    }

    #[test]
    fn font_sizing_and_doubling() {
        let mut s = Settings::default();
        assert_eq!(s.effective_font_px(), 16.0);

        s.decrease_text_size();
        assert_eq!(s.effective_font_px(), 14.0);
        s.decrease_text_size();
        assert_eq!(s.effective_font_px(), 12.0);
        s.decrease_text_size();
        assert_eq!(s.effective_font_px(), 12.0);

        s.increase_text_size();
        assert_eq!(s.effective_font_px(), 14.0);
        s.increase_text_size();
        assert_eq!(s.effective_font_px(), 16.0);
        s.increase_text_size();
        assert_eq!(s.effective_font_px(), 19.0);
        s.increase_text_size();
        assert_eq!(s.effective_font_px(), 23.0);
        s.increase_text_size();
        assert_eq!(s.effective_font_px(), 23.0);

        s.double_font_size = true;
        assert_eq!(s.effective_font_px(), 46.0);
    }

    #[test]
    fn turn_everything_off_closes_all_privacy_gates() {
        let mut s = Settings {
            privacy_allow_currency_rates: true,
            privacy_allow_extension_updates: true,
            privacy_allow_extension_network: true,
            privacy_allow_update_checks: true,
            privacy_allow_sync: true,
            ..Settings::default()
        };
        s.turn_everything_off();
        assert!(!s.privacy_allow_currency_rates);
        assert!(!s.privacy_allow_extension_updates);
        assert!(!s.privacy_allow_extension_network);
        assert!(!s.privacy_allow_update_checks);
        assert!(!s.privacy_allow_sync);
    }

    #[test]
    fn serde_partial_json_fills_defaults_and_normalizes() {
        let mut s: Settings = serde_json::from_str(
            r#"{"pinned": true, "math_significant_digits": 99, "backups_to_keep": 0}"#,
        )
        .unwrap();
        assert!(s.pinned);
        assert_eq!(s.global_hotkey, "Alt+A");
        assert_eq!(s.light_theme, "Paper Cream");
        assert_eq!(s.font_family, DEFAULT_FONT_FAMILY);
        assert_eq!(s.clamped_math_significant_digits(), 7);
        assert_eq!(s.clamped_backups_to_keep(), 1);
        s.font_family = "   ".into();
        s.normalize();
        assert_eq!(s.font_family, DEFAULT_FONT_FAMILY);
        assert_eq!(s.math_significant_digits, 7);
        assert_eq!(s.backups_to_keep, 1);

        let mut s2: Settings =
            serde_json::from_str(r#"{"font_family": "  JetBrains Mono  "}"#).unwrap();
        s2.normalize();
        assert_eq!(s2.font_family, "JetBrains Mono");
    }
}
