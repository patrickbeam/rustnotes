use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::tok::TextStyle;

pub use crate::domain::DEFAULT_FONT_FAMILY;

const MESLO_REGULAR: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-Regular.ttf");
const MESLO_BOLD: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-Bold.ttf");
const MESLO_ITALIC: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-Italic.ttf");
const MESLO_BOLD_ITALIC: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-BoldItalic.ttf");

/// Bundled Meslo LG M font faces (Regular, Bold, Italic, Bold Italic) registered in Rune's
/// `AppSpec::fonts` to match AntiNote for Mac typography.
pub const APP_FONTS: &[&[u8]] = &[MESLO_REGULAR, MESLO_BOLD, MESLO_ITALIC, MESLO_BOLD_ITALIC];

/// Sans and mono CSS family stacks for `AppSpec::families`.
pub const APP_FAMILIES: (&str, &str) = (DEFAULT_FONT_FAMILY, DEFAULT_FONT_FAMILY);

/// Generic CSS keyword that Rune expands to the platform's system monospace font.
pub const SYSTEM_MONO_FAMILY: &str = "ui-monospace";
pub const SYSTEM_MONO_LABEL: &str = "System Monospace";

/// Supported font file extensions for user-imported custom fonts.
pub const SUPPORTED_FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "ttc", "otc"];

/// Matches Rune's 64 MiB safety cap for `Tx::add_font`.
pub const MAX_FONT_FILE_BYTES: usize = 64 * 1024 * 1024;

/// Format a single font family name as a CSS font-family token for Rune.
pub fn format_css_family(family: &str) -> String {
    let trimmed = family.trim();
    if trimmed.eq_ignore_ascii_case(SYSTEM_MONO_FAMILY) {
        return SYSTEM_MONO_FAMILY.to_owned();
    }
    let escaped = trimmed.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Build the CSS font stack for the note/editor slot (`Family::Mono`), falling back to
/// bundled `Meslo LG M` so missing glyphs or uninstalled fonts never render broken tofu.
pub fn note_font_stack(family: &str) -> String {
    let trimmed = family.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(DEFAULT_FONT_FAMILY) {
        return DEFAULT_FONT_FAMILY.to_owned();
    }
    format!(
        "{}, {}",
        format_css_family(trimmed),
        format_css_family(DEFAULT_FONT_FAMILY)
    )
}

/// Human-readable display label for a stored font family setting.
pub fn font_display_name(family: &str) -> &str {
    let trimmed = family.trim();
    if trimmed.is_empty() {
        DEFAULT_FONT_FAMILY
    } else if trimmed.eq_ignore_ascii_case(SYSTEM_MONO_FAMILY) {
        SYSTEM_MONO_LABEL
    } else {
        trimmed
    }
}

/// Whether `path` has a supported font file extension (`.ttf`, `.otf`, `.ttc`, `.otc`).
pub fn is_supported_font_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            SUPPORTED_FONT_EXTENSIONS
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        })
}

/// Build a `TextStyle` for note body text in the configured note font.
pub const fn note_text_style(size: f32, bold: bool, italic: bool) -> TextStyle {
    let weight = if bold { 700.0 } else { 400.0 };
    let base = TextStyle::new(size, weight).mono().lh(size * 1.48);
    if italic {
        base.italic()
    } else {
        base
    }
}

/// Build a compact UI chrome `TextStyle`.
pub const fn ui_text_style(size: f32, bold: bool) -> TextStyle {
    let weight = if bold { 600.0 } else { 400.0 };
    TextStyle::new(size, weight).lh(size * 1.32)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontSourceKind {
    Bundled,
    Custom,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum FontFilter {
    #[default]
    All,
    Monospace,
    Proportional,
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontOption {
    pub family: String,
    pub display_name: String,
    pub monospace: bool,
    pub source: FontSourceKind,
}

#[derive(Clone, Debug)]
struct CustomFontFile {
    path: PathBuf,
    bytes: Arc<[u8]>,
    families: Vec<String>,
    registered: bool,
}

#[derive(Clone, Debug)]
struct SystemFontEntry {
    name: String,
    monospace: bool,
}

/// Catalog of bundled, user-imported (`<data_dir>/fonts/`), and installed system fonts.
#[derive(Clone, Debug)]
pub struct FontRegistry {
    fonts_dir: PathBuf,
    custom_files: Vec<CustomFontFile>,
    system_fonts: Vec<SystemFontEntry>,
    system_loaded: bool,
    options: Vec<FontOption>,
}

impl FontRegistry {
    pub fn new(fonts_dir: PathBuf) -> Self {
        let custom_files = load_custom_font_files(&fonts_dir);
        let mut reg = Self {
            fonts_dir,
            custom_files,
            system_fonts: Vec::new(),
            system_loaded: false,
            options: Vec::new(),
        };
        reg.rebuild_options();
        reg
    }

    pub fn fonts_dir(&self) -> &Path {
        &self.fonts_dir
    }

    /// Lazily query installed system fonts from Rune's platform font registry once.
    pub fn ensure_system_fonts_loaded(&mut self) {
        if self.system_loaded {
            return;
        }
        self.system_loaded = true;
        self.system_fonts = rune::text::installed_families()
            .iter()
            .map(|fam| SystemFontEntry {
                name: fam.name().to_owned(),
                monospace: fam.monospace(),
            })
            .collect();
        self.rebuild_options();
    }

    /// Replace the cached system font list (useful for deterministic tests).
    pub fn set_system_fonts_for_test(&mut self, families: Vec<(String, bool)>) {
        self.system_loaded = true;
        self.system_fonts = families
            .into_iter()
            .map(|(name, monospace)| SystemFontEntry { name, monospace })
            .collect();
        self.rebuild_options();
    }

    /// Register any custom font blobs loaded from disk that have not yet been sent to Rune.
    pub fn register_pending_custom_fonts(
        &mut self,
        mut register: impl FnMut(Arc<[u8]>) -> Vec<String>,
    ) -> bool {
        let mut any = false;
        for entry in &mut self.custom_files {
            if !entry.registered {
                entry.families = register(entry.bytes.clone());
                entry.registered = true;
                any = true;
            }
        }
        if any {
            self.rebuild_options();
        }
        any
    }

    /// Import a font file from disk into `<data_dir>/fonts/` and register it with Rune.
    pub fn import_font_file(
        &mut self,
        src_path: &Path,
        register: impl FnMut(Arc<[u8]>) -> Vec<String>,
    ) -> Result<Vec<String>, String> {
        if !is_supported_font_file(src_path) {
            return Err("Unsupported font format (use .ttf, .otf, .ttc, or .otc)".into());
        }
        let meta = fs::metadata(src_path)
            .map_err(|e| format!("Couldn't read font file '{}': {e}", src_path.display()))?;
        if meta.len() == 0 {
            return Err("Font file is empty".into());
        }
        if meta.len() as usize > MAX_FONT_FILE_BYTES {
            return Err("Font file exceeds 64 MiB limit".into());
        }
        let bytes = fs::read(src_path)
            .map_err(|e| format!("Couldn't read font file '{}': {e}", src_path.display()))?;
        let file_name = src_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("custom-font.ttf");
        self.import_font_bytes(file_name, bytes, register)
    }

    /// Validate, register, and persist font bytes under `<data_dir>/fonts/`.
    pub fn import_font_bytes(
        &mut self,
        file_name: &str,
        bytes: Vec<u8>,
        mut register: impl FnMut(Arc<[u8]>) -> Vec<String>,
    ) -> Result<Vec<String>, String> {
        if bytes.is_empty() {
            return Err("Font file is empty".into());
        }
        if bytes.len() > MAX_FONT_FILE_BYTES {
            return Err("Font file exceeds 64 MiB limit".into());
        }
        let arc_bytes: Arc<[u8]> = Arc::from(bytes);
        let families = register(arc_bytes.clone());
        if families.is_empty() {
            return Err("Unrecognized or corrupted font file".into());
        }

        // If identical bytes are already imported, return its families without duplicating files.
        if let Some(existing) = self
            .custom_files
            .iter_mut()
            .find(|e| e.bytes.as_ref() == arc_bytes.as_ref())
        {
            existing.families = families.clone();
            existing.registered = true;
            self.rebuild_options();
            return Ok(families);
        }

        fs::create_dir_all(&self.fonts_dir)
            .map_err(|e| format!("Couldn't create fonts directory: {e}"))?;
        let dest = unique_font_destination(&self.fonts_dir, file_name);
        fs::write(&dest, arc_bytes.as_ref())
            .map_err(|e| format!("Couldn't save font file '{}': {e}", dest.display()))?;

        self.custom_files.push(CustomFontFile {
            path: dest,
            bytes: arc_bytes,
            families: families.clone(),
            registered: true,
        });
        self.rebuild_options();
        Ok(families)
    }

    /// Remove all custom imported font files providing `family`.
    pub fn remove_custom_font_family(&mut self, family: &str) -> usize {
        let mut removed = 0usize;
        self.custom_files.retain(|entry| {
            let matches = entry
                .families
                .iter()
                .any(|f| f.eq_ignore_ascii_case(family));
            if matches {
                let _ = fs::remove_file(&entry.path);
                removed += 1;
                false
            } else {
                true
            }
        });
        if removed > 0 {
            self.rebuild_options();
        }
        removed
    }

    pub fn has_custom_fonts(&self) -> bool {
        self.options
            .iter()
            .any(|opt| opt.source == FontSourceKind::Custom)
    }

    pub fn options(&self) -> &[FontOption] {
        &self.options
    }

    pub fn find(&self, family: &str) -> Option<&FontOption> {
        let needle = family.trim();
        self.options
            .iter()
            .find(|opt| opt.family.eq_ignore_ascii_case(needle))
    }

    pub fn filtered(&self, query: &str, filter: FontFilter) -> Vec<&FontOption> {
        let q = query.trim().to_ascii_lowercase();
        let mut prefix_matches = Vec::new();
        let mut other_matches = Vec::new();

        for opt in &self.options {
            let passes_filter = match filter {
                FontFilter::All => true,
                FontFilter::Monospace => opt.monospace,
                FontFilter::Proportional => !opt.monospace,
                FontFilter::Custom => opt.source == FontSourceKind::Custom,
            };
            if !passes_filter {
                continue;
            }
            if q.is_empty() {
                other_matches.push(opt);
                continue;
            }
            let disp_lower = opt.display_name.to_ascii_lowercase();
            let fam_lower = opt.family.to_ascii_lowercase();
            if disp_lower.starts_with(&q) || fam_lower.starts_with(&q) {
                prefix_matches.push(opt);
            } else if disp_lower.contains(&q) || fam_lower.contains(&q) {
                other_matches.push(opt);
            }
        }

        prefix_matches.extend(other_matches);
        prefix_matches
    }

    fn rebuild_options(&mut self) {
        let mut seen = HashSet::new();
        let mut out = Vec::new();

        // 1. Built-in / always-available options
        for opt in [
            FontOption {
                family: DEFAULT_FONT_FAMILY.to_owned(),
                display_name: DEFAULT_FONT_FAMILY.to_owned(),
                monospace: true,
                source: FontSourceKind::Bundled,
            },
            FontOption {
                family: SYSTEM_MONO_FAMILY.to_owned(),
                display_name: SYSTEM_MONO_LABEL.to_owned(),
                monospace: true,
                source: FontSourceKind::Bundled,
            },
        ] {
            seen.insert(opt.family.to_ascii_lowercase());
            out.push(opt);
        }

        // 2. Custom imported fonts (sorted case-insensitively)
        let mut custom_names: Vec<String> = self
            .custom_files
            .iter()
            .flat_map(|f| f.families.iter().cloned())
            .collect();
        custom_names.sort_by_cached_key(|a| a.to_ascii_lowercase());
        for name in custom_names {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                continue;
            }
            if seen.insert(trimmed.to_ascii_lowercase()) {
                out.push(FontOption {
                    family: trimmed.to_owned(),
                    display_name: trimmed.to_owned(),
                    monospace: looks_monospace_name(trimmed),
                    source: FontSourceKind::Custom,
                });
            }
        }

        // 3. System installed fonts (already sorted by Rune, deduplicated against bundled/custom)
        let mut system_sorted = self.system_fonts.clone();
        system_sorted.sort_by_cached_key(|a| a.name.to_ascii_lowercase());
        for entry in system_sorted {
            let trimmed = entry.name.trim();
            if trimmed.is_empty() {
                continue;
            }
            if seen.insert(trimmed.to_ascii_lowercase()) {
                out.push(FontOption {
                    family: trimmed.to_owned(),
                    display_name: trimmed.to_owned(),
                    monospace: entry.monospace,
                    source: FontSourceKind::System,
                });
            }
        }

        self.options = out;
    }
}

fn load_custom_font_files(dir: &Path) -> Vec<CustomFontFile> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_supported_font_file(p))
        .collect();
    paths.sort();

    let mut out = Vec::new();
    for path in paths {
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.len() == 0 || meta.len() as usize > MAX_FONT_FILE_BYTES {
            continue;
        }
        if let Ok(bytes) = fs::read(&path) {
            out.push(CustomFontFile {
                path,
                bytes: Arc::from(bytes),
                families: Vec::new(),
                registered: false,
            });
        }
    }
    out
}

fn sanitize_font_filename(name: &str) -> (String, String) {
    let p = Path::new(name);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| {
            SUPPORTED_FONT_EXTENSIONS
                .iter()
                .any(|allowed| e.eq_ignore_ascii_case(allowed))
        })
        .unwrap_or("ttf")
        .to_ascii_lowercase();
    let stem_raw = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("custom-font");
    let stem: String = stem_raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stem = stem.trim_matches(|c| c == '.' || c == '_');
    let clean_stem = if stem.is_empty() {
        "custom-font".to_owned()
    } else {
        stem.to_owned()
    };
    (clean_stem, ext)
}

fn unique_font_destination(dir: &Path, original_name: &str) -> PathBuf {
    let (stem, ext) = sanitize_font_filename(original_name);
    let candidate = dir.join(format!("{stem}.{ext}"));
    if !candidate.exists() {
        return candidate;
    }
    for idx in 1..10_000 {
        let next = dir.join(format!("{stem}-{idx}.{ext}"));
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{stem}-{}.{ext}", uuid::Uuid::new_v4()))
}

fn looks_monospace_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "mono",
        "code",
        "console",
        "courier",
        "consolas",
        "menlo",
        "meslo",
        "iosevka",
        "hack",
        "inconsolata",
        "monaco",
        "fixed",
        "typewriter",
        "terminal",
        "term",
        "nerd font",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Family;

    #[test]
    fn bundled_meslo_fonts_are_valid_ttf_blobs() {
        assert_eq!(APP_FONTS.len(), 4);
        for bytes in APP_FONTS {
            assert!(bytes.len() > 10_000, "font asset unexpectedly small");
            assert_eq!(&bytes[..4], &[0x00, 0x01, 0x00, 0x00]);
        }
        assert_eq!(APP_FAMILIES, ("Meslo LG M", "Meslo LG M"));
    }

    #[test]
    fn note_text_style_selects_weight_and_italic() {
        let regular = note_text_style(16.0, false, false);
        assert_eq!(regular.family, Family::Mono);
        assert_eq!(regular.weight, 400.0);
        assert!(!regular.italic);

        let bold = note_text_style(16.0, true, false);
        assert_eq!(bold.weight, 700.0);
        assert!(!bold.italic);

        let italic = note_text_style(16.0, false, true);
        assert_eq!(italic.weight, 400.0);
        assert!(italic.italic);

        let bold_italic = note_text_style(16.0, true, true);
        assert_eq!(bold_italic.weight, 700.0);
        assert!(bold_italic.italic);
    }

    #[test]
    fn note_font_stack_quotes_names_and_appends_bundled_fallback() {
        assert_eq!(note_font_stack(""), "Meslo LG M");
        assert_eq!(note_font_stack("Meslo LG M"), "Meslo LG M");
        assert_eq!(note_font_stack("meslo lg m"), "Meslo LG M");
        assert_eq!(
            note_font_stack("ui-monospace"),
            "ui-monospace, \"Meslo LG M\""
        );
        assert_eq!(
            note_font_stack("0xProto"),
            "\"0xProto\", \"Meslo LG M\""
        );
        assert_eq!(
            note_font_stack("JetBrains Mono"),
            "\"JetBrains Mono\", \"Meslo LG M\""
        );
    }

    #[test]
    fn registry_deduplicates_filters_and_imports_custom_fonts() {
        let tmp = std::env::temp_dir().join(format!("rustnotes-fonts-{}", uuid::Uuid::new_v4()));
        let mut reg = FontRegistry::new(tmp.clone());
        reg.set_system_fonts_for_test(vec![
            ("Meslo LG M".into(), true), // duplicate of bundled -> skipped
            ("JetBrains Mono".into(), true),
            ("Inter".into(), false),
            ("Georgia".into(), false),
        ]);

        // Bundled first, then deduplicated system fonts
        let names: Vec<&str> = reg.options().iter().map(|o| o.family.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "Meslo LG M",
                "ui-monospace",
                "Georgia",
                "Inter",
                "JetBrains Mono"
            ]
        );

        let mono: Vec<&str> = reg
            .filtered("", FontFilter::Monospace)
            .into_iter()
            .map(|o| o.family.as_str())
            .collect();
        assert_eq!(mono, vec!["Meslo LG M", "ui-monospace", "JetBrains Mono"]);

        let prop: Vec<&str> = reg
            .filtered("", FontFilter::Proportional)
            .into_iter()
            .map(|o| o.family.as_str())
            .collect();
        assert_eq!(prop, vec!["Georgia", "Inter"]);

        let search: Vec<&str> = reg
            .filtered("jet", FontFilter::All)
            .into_iter()
            .map(|o| o.family.as_str())
            .collect();
        assert_eq!(search, vec!["JetBrains Mono"]);

        // Import custom font bytes
        let imported = reg
            .import_font_bytes("MyCustomMono.ttf", MESLO_REGULAR.to_vec(), |_| {
                vec!["My Custom Mono".into()]
            })
            .unwrap();
        assert_eq!(imported, vec!["My Custom Mono"]);
        assert!(reg.has_custom_fonts());
        assert_eq!(
            reg.filtered("", FontFilter::Custom)
                .into_iter()
                .map(|o| o.family.as_str())
                .collect::<Vec<_>>(),
            vec!["My Custom Mono"]
        );

        // Reload from disk picks up the saved file
        let mut reloaded = FontRegistry::new(tmp.clone());
        assert!(reloaded.register_pending_custom_fonts(|_| vec!["My Custom Mono".into()]));
        assert!(reloaded.find("My Custom Mono").is_some());

        // Remove custom font deletes it from disk and options
        assert_eq!(reloaded.remove_custom_font_family("My Custom Mono"), 1);
        assert!(!reloaded.has_custom_fonts());
        assert!(reloaded.find("My Custom Mono").is_none());

        let _ = fs::remove_dir_all(&tmp);
    }
}
