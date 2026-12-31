use std::fs;
use std::path::PathBuf;

use rune::Color;
use serde::{Deserialize, Serialize};

use crate::domain::{ColorMode, KeywordKind, PaperOpacity, Settings};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemePalette {
    pub name: String,
    pub is_dark_theme: bool,
    pub background: String,
    pub background_fade: String,
    pub type_main: String,
    pub type_subtle: String,
    pub type_subtle_plus: String,
    pub type_highlight: String,
    pub type_light: String,
    pub type_superlight: String,
    pub type_hyper_light: String,
    pub type_reverse: String,
    pub accent1_main: String,
    pub accent1_secondary: String,
    pub accent1_tertiary: String,
    pub accent2_main: String,
    pub accent2_secondary: String,
    pub accent3_main: String,
    pub accent3_secondary: String,
    pub accent4_main: String,
    pub accent4_secondary: String,
    pub accent5_main: String,
    pub accent5_secondary: String,
    pub grid_superlight: String,
    pub grid_clear: String,
    pub grid_bold: String,
}

impl ThemePalette {
    pub fn accent_for_keyword(&self, kind: KeywordKind) -> Color {
        match kind {
            KeywordKind::List => hex_to_color(&self.accent1_main),
            KeywordKind::Math => hex_to_color(&self.accent2_main),
            KeywordKind::Sum => hex_to_color(&self.accent3_main),
            KeywordKind::Average => hex_to_color(&self.accent4_main),
            KeywordKind::Count => hex_to_color(&self.accent5_main),
            KeywordKind::Code => hex_to_color(&self.accent1_secondary),
        }
    }

    pub fn grid_color(&self, opacity: PaperOpacity) -> Color {
        match opacity {
            PaperOpacity::Subtle => hex_to_color(&self.grid_superlight),
            PaperOpacity::Clear => hex_to_color(&self.grid_clear),
            PaperOpacity::Bold => hex_to_color(&self.grid_bold),
        }
    }
}

pub fn parse_hex_rgba(hex: &str) -> [u8; 4] {
    let raw = hex.trim().trim_start_matches('#');
    match raw.len() {
        3 => {
            let r = parse_hex_nibble(&raw[0..1]);
            let g = parse_hex_nibble(&raw[1..2]);
            let b = parse_hex_nibble(&raw[2..3]);
            match (r, g, b) {
                (Some(r), Some(g), Some(b)) => [r * 17, g * 17, b * 17, 255],
                _ => [0, 0, 0, 255],
            }
        }
        4 => {
            let r = parse_hex_nibble(&raw[0..1]);
            let g = parse_hex_nibble(&raw[1..2]);
            let b = parse_hex_nibble(&raw[2..3]);
            let a = parse_hex_nibble(&raw[3..4]);
            match (r, g, b, a) {
                (Some(r), Some(g), Some(b), Some(a)) => [r * 17, g * 17, b * 17, a * 17],
                _ => [0, 0, 0, 255],
            }
        }
        6 => {
            let r = u8::from_str_radix(&raw[0..2], 16).ok();
            let g = u8::from_str_radix(&raw[2..4], 16).ok();
            let b = u8::from_str_radix(&raw[4..6], 16).ok();
            match (r, g, b) {
                (Some(r), Some(g), Some(b)) => [r, g, b, 255],
                _ => [0, 0, 0, 255],
            }
        }
        8 => {
            let r = u8::from_str_radix(&raw[0..2], 16).ok();
            let g = u8::from_str_radix(&raw[2..4], 16).ok();
            let b = u8::from_str_radix(&raw[4..6], 16).ok();
            let a = u8::from_str_radix(&raw[6..8], 16).ok();
            match (r, g, b, a) {
                (Some(r), Some(g), Some(b), Some(a)) => [r, g, b, a],
                _ => [0, 0, 0, 255],
            }
        }
        _ => [0, 0, 0, 255],
    }
}

fn parse_hex_nibble(s: &str) -> Option<u8> {
    u8::from_str_radix(s, 16).ok()
}

pub fn hex_to_color(hex: &str) -> Color {
    let [r, g, b, a] = parse_hex_rgba(hex);
    Color::srgba_u8(r, g, b, a)
}

pub fn hex_to_color_alpha(hex: &str, alpha: u8) -> Color {
    let [r, g, b, _] = parse_hex_rgba(hex);
    Color::srgba_u8(r, g, b, alpha)
}

/// WCAG relative luminance of a Rune linear-sRGB [`Color`].
pub fn relative_luminance(c: Color) -> f32 {
    0.2126 * c.r.clamp(0.0, 1.0)
        + 0.7152 * c.g.clamp(0.0, 1.0)
        + 0.0722 * c.b.clamp(0.0, 1.0)
}

/// WCAG contrast ratio between two opaque colors (1.0 ..= 21.0).
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Pick high-contrast foreground ink (`#0c1821` or `#ffffff`) for any background fill.
/// Uses the WCAG crossover luminance (`0.20`) so bright fills receive deep dark ink
/// (yielding >= 7:1 contrast on fills with luminance > 0.35) and dark fills receive crisp white.
pub fn contrast_ink(bg: Color) -> Color {
    if relative_luminance(bg) > 0.20 {
        Color::srgb_u8(12, 24, 33)
    } else {
        Color::WHITE
    }
}

pub fn builtin_themes() -> Vec<ThemePalette> {
    vec![
        ThemePalette {
            name: "Paper Cream".into(),
            is_dark_theme: false,
            background: "#FAF6EE".into(),
            background_fade: "#F3EDE0".into(),
            type_main: "#2C2825".into(),
            type_subtle: "#6B635B".into(),
            type_subtle_plus: "#544D46".into(),
            type_highlight: "#1A1715".into(),
            type_light: "#9B9186".into(),
            type_superlight: "#C9C0B4".into(),
            type_hyper_light: "#E6DFD3".into(),
            type_reverse: "#FAF6EE".into(),
            accent1_main: "#C85A32".into(),
            accent1_secondary: "#A64623".into(),
            accent1_tertiary: "#F4DDD4".into(),
            accent2_main: "#2F6F8F".into(),
            accent2_secondary: "#D7E8F0".into(),
            accent3_main: "#4C7A4B".into(),
            accent3_secondary: "#DCEAD9".into(),
            accent4_main: "#8A5699".into(),
            accent4_secondary: "#EADDF0".into(),
            accent5_main: "#B57B1B".into(),
            accent5_secondary: "#F5E7CC".into(),
            grid_superlight: "#2C282514".into(),
            grid_clear: "#2C282528".into(),
            grid_bold: "#2C282545".into(),
        },
        ThemePalette {
            name: "Sakura Stationery".into(),
            is_dark_theme: false,
            background: "#FDF5F7".into(),
            background_fade: "#F8E8ED".into(),
            type_main: "#38242C".into(),
            type_subtle: "#7A5966".into(),
            type_subtle_plus: "#61434F".into(),
            type_highlight: "#221319".into(),
            type_light: "#A88A96".into(),
            type_superlight: "#D7BFC8".into(),
            type_hyper_light: "#EFE0E6".into(),
            type_reverse: "#FDF5F7".into(),
            accent1_main: "#D14D72".into(),
            accent1_secondary: "#A83556".into(),
            accent1_tertiary: "#FADCE4".into(),
            accent2_main: "#4A7C9B".into(),
            accent2_secondary: "#DCEBF4".into(),
            accent3_main: "#4F8A6E".into(),
            accent3_secondary: "#D9EDE3".into(),
            accent4_main: "#8E5EA2".into(),
            accent4_secondary: "#EDE0F3".into(),
            accent5_main: "#C97A34".into(),
            accent5_secondary: "#F8E6D4".into(),
            grid_superlight: "#38242C14".into(),
            grid_clear: "#38242C28".into(),
            grid_bold: "#38242C45".into(),
        },
        ThemePalette {
            name: "Matcha Notebook".into(),
            is_dark_theme: false,
            background: "#F4F7F0".into(),
            background_fade: "#E8EFE0".into(),
            type_main: "#263124".into(),
            type_subtle: "#5B6D56".into(),
            type_subtle_plus: "#475743".into(),
            type_highlight: "#171F15".into(),
            type_light: "#899A83".into(),
            type_superlight: "#C1CDBB".into(),
            type_hyper_light: "#E1E8DC".into(),
            type_reverse: "#F4F7F0".into(),
            accent1_main: "#4D7C3F".into(),
            accent1_secondary: "#3A602E".into(),
            accent1_tertiary: "#DCEAD6".into(),
            accent2_main: "#3B7A8C".into(),
            accent2_secondary: "#D8EAEF".into(),
            accent3_main: "#7D8C32".into(),
            accent3_secondary: "#E9EED2".into(),
            accent4_main: "#875D8F".into(),
            accent4_secondary: "#EBDFF0".into(),
            accent5_main: "#B86E2B".into(),
            accent5_secondary: "#F5E4D3".into(),
            grid_superlight: "#26312414".into(),
            grid_clear: "#26312428".into(),
            grid_bold: "#26312445".into(),
        },
        ThemePalette {
            name: "Flexoki Light".into(),
            is_dark_theme: false,
            background: "#FFFCF0".into(),
            background_fade: "#F2F0E5".into(),
            type_main: "#100F0F".into(),
            type_subtle: "#6F6E69".into(),
            type_subtle_plus: "#575653".into(),
            type_highlight: "#100F0F".into(),
            type_light: "#878580".into(),
            type_superlight: "#CECDC3".into(),
            type_hyper_light: "#E6E4D9".into(),
            type_reverse: "#FFFCF0".into(),
            accent1_main: "#BC5215".into(),
            accent1_secondary: "#DA702C".into(),
            accent1_tertiary: "#F7E4D4".into(),
            accent2_main: "#205EA6".into(),
            accent2_secondary: "#DAE8F5".into(),
            accent3_main: "#66800B".into(),
            accent3_secondary: "#E8EED2".into(),
            accent4_main: "#5E409D".into(),
            accent4_secondary: "#E6E0F5".into(),
            accent5_main: "#AF3029".into(),
            accent5_secondary: "#F5D9D7".into(),
            grid_superlight: "#100F0F14".into(),
            grid_clear: "#100F0F26".into(),
            grid_bold: "#100F0F42".into(),
        },
        ThemePalette {
            name: "Gruvbox".into(),
            is_dark_theme: true,
            background: "#282828".into(),
            background_fade: "#1D2021".into(),
            type_main: "#EBDBB2".into(),
            type_subtle: "#BDAE93".into(),
            type_subtle_plus: "#D5C4A1".into(),
            type_highlight: "#FBF1C7".into(),
            type_light: "#928374".into(),
            type_superlight: "#665C54".into(),
            type_hyper_light: "#3C3836".into(),
            type_reverse: "#282828".into(),
            accent1_main: "#FABD2F".into(),
            accent1_secondary: "#D79921".into(),
            accent1_tertiary: "#504945".into(),
            accent2_main: "#83A598".into(),
            accent2_secondary: "#458588".into(),
            accent3_main: "#B8BB26".into(),
            accent3_secondary: "#98971A".into(),
            accent4_main: "#D3869B".into(),
            accent4_secondary: "#B16286".into(),
            accent5_main: "#FE8019".into(),
            accent5_secondary: "#D65D0E".into(),
            grid_superlight: "#EBDBB214".into(),
            grid_clear: "#EBDBB226".into(),
            grid_bold: "#EBDBB242".into(),
        },
        ThemePalette {
            name: "Kyoto Ink".into(),
            is_dark_theme: true,
            background: "#1B1E24".into(),
            background_fade: "#14171C".into(),
            type_main: "#E4DFD3".into(),
            type_subtle: "#A9A396".into(),
            type_subtle_plus: "#C4BEB0".into(),
            type_highlight: "#F5F1E8".into(),
            type_light: "#7B776E".into(),
            type_superlight: "#4D4F54".into(),
            type_hyper_light: "#2B303A".into(),
            type_reverse: "#1B1E24".into(),
            accent1_main: "#E07A5F".into(),
            accent1_secondary: "#C06147".into(),
            accent1_tertiary: "#3A2B29".into(),
            accent2_main: "#76A9C5".into(),
            accent2_secondary: "#4C7790".into(),
            accent3_main: "#8AB17D".into(),
            accent3_secondary: "#5B7B51".into(),
            accent4_main: "#B48EAD".into(),
            accent4_secondary: "#7F5F7A".into(),
            accent5_main: "#E9C46A".into(),
            accent5_secondary: "#B08D3B".into(),
            grid_superlight: "#E4DFD314".into(),
            grid_clear: "#E4DFD326".into(),
            grid_bold: "#E4DFD342".into(),
        },
        ThemePalette {
            name: "Catppuccin Mocha".into(),
            is_dark_theme: true,
            background: "#1E1E2E".into(),
            background_fade: "#181825".into(),
            type_main: "#CDD6F4".into(),
            type_subtle: "#A6ADC8".into(),
            type_subtle_plus: "#BAC2DE".into(),
            type_highlight: "#FFFFFF".into(),
            type_light: "#7F849C".into(),
            type_superlight: "#585B70".into(),
            type_hyper_light: "#313244".into(),
            type_reverse: "#1E1E2E".into(),
            accent1_main: "#CBA6F7".into(),
            accent1_secondary: "#9374BD".into(),
            accent1_tertiary: "#382F4B".into(),
            accent2_main: "#89B4FA".into(),
            accent2_secondary: "#567BB8".into(),
            accent3_main: "#A6E3A1".into(),
            accent3_secondary: "#6EA669".into(),
            accent4_main: "#F5C2E7".into(),
            accent4_secondary: "#B682A8".into(),
            accent5_main: "#FAB387".into(),
            accent5_secondary: "#BE7C54".into(),
            grid_superlight: "#CDD6F414".into(),
            grid_clear: "#CDD6F426".into(),
            grid_bold: "#CDD6F442".into(),
        },
        ThemePalette {
            name: "Tokyo Night".into(),
            is_dark_theme: true,
            background: "#1A1B26".into(),
            background_fade: "#16161E".into(),
            type_main: "#C0CAF5".into(),
            type_subtle: "#9AA5CE".into(),
            type_subtle_plus: "#A9B1D6".into(),
            type_highlight: "#E0E6FF".into(),
            type_light: "#565F89".into(),
            type_superlight: "#414868".into(),
            type_hyper_light: "#292E42".into(),
            type_reverse: "#1A1B26".into(),
            accent1_main: "#7AA2F7".into(),
            accent1_secondary: "#4D70B8".into(),
            accent1_tertiary: "#283457".into(),
            accent2_main: "#7DCFFF".into(),
            accent2_secondary: "#488FB8".into(),
            accent3_main: "#9ECE6A".into(),
            accent3_secondary: "#6B9142".into(),
            accent4_main: "#BB9AF7".into(),
            accent4_secondary: "#8364BA".into(),
            accent5_main: "#E0AF68".into(),
            accent5_secondary: "#A67B3D".into(),
            grid_superlight: "#C0CAF514".into(),
            grid_clear: "#C0CAF526".into(),
            grid_bold: "#C0CAF542".into(),
        },
        ThemePalette {
            name: "Nord".into(),
            is_dark_theme: true,
            background: "#2E3440".into(),
            background_fade: "#272C36".into(),
            type_main: "#ECEFF4".into(),
            type_subtle: "#D8DEE9".into(),
            type_subtle_plus: "#E5E9F0".into(),
            type_highlight: "#FFFFFF".into(),
            type_light: "#8F9BB0".into(),
            type_superlight: "#4C566A".into(),
            type_hyper_light: "#3B4252".into(),
            type_reverse: "#2E3440".into(),
            accent1_main: "#88C0D0".into(),
            accent1_secondary: "#5E81AC".into(),
            accent1_tertiary: "#3B4B5B".into(),
            accent2_main: "#81A1C1".into(),
            accent2_secondary: "#577494".into(),
            accent3_main: "#A3BE8C".into(),
            accent3_secondary: "#748C60".into(),
            accent4_main: "#B48EAD".into(),
            accent4_secondary: "#84627E".into(),
            accent5_main: "#EBCB8B".into(),
            accent5_secondary: "#B8995C".into(),
            grid_superlight: "#ECEFF414".into(),
            grid_clear: "#ECEFF426".into(),
            grid_bold: "#ECEFF442".into(),
        },
        ThemePalette {
            name: "Shadow Moss".into(),
            is_dark_theme: true,
            background: "#292D2D".into(),
            background_fade: "#364041".into(),
            type_main: "#F2F6F7".into(),
            type_subtle: "#9AA5A6".into(),
            type_subtle_plus: "#C6D0D1".into(),
            type_highlight: "#9BC6D3".into(),
            type_light: "#7E8B8C".into(),
            type_superlight: "#586364".into(),
            type_hyper_light: "#3E4647".into(),
            type_reverse: "#1F2323".into(),
            accent1_main: "#A82831".into(),
            accent1_secondary: "#5F9199".into(),
            accent1_tertiary: "#395458".into(),
            accent2_main: "#9BC6D3".into(),
            accent2_secondary: "#395458".into(),
            accent3_main: "#79AE96".into(),
            accent3_secondary: "#32473E".into(),
            accent4_main: "#918070".into(),
            accent4_secondary: "#443C36".into(),
            accent5_main: "#7BC290".into(),
            accent5_secondary: "#314A39".into(),
            grid_superlight: "#F2F6F712".into(),
            grid_clear: "#F2F6F724".into(),
            grid_bold: "#F2F6F73E".into(),
        },
        ThemePalette {
            name: "Flexoki Dark".into(),
            is_dark_theme: true,
            background: "#100F0F".into(),
            background_fade: "#1C1B1A".into(),
            type_main: "#CECDC3".into(),
            type_subtle: "#878580".into(),
            type_subtle_plus: "#B7B5AC".into(),
            type_highlight: "#FFFCF0".into(),
            type_light: "#6F6E69".into(),
            type_superlight: "#403E3C".into(),
            type_hyper_light: "#282726".into(),
            type_reverse: "#100F0F".into(),
            accent1_main: "#DA702C".into(),
            accent1_secondary: "#BC5215".into(),
            accent1_tertiary: "#3A2619".into(),
            accent2_main: "#4385BE".into(),
            accent2_secondary: "#205EA6".into(),
            accent3_main: "#879A39".into(),
            accent3_secondary: "#66800B".into(),
            accent4_main: "#8B7EC8".into(),
            accent4_secondary: "#5E409D".into(),
            accent5_main: "#D14D41".into(),
            accent5_secondary: "#AF3029".into(),
            grid_superlight: "#CECDC314".into(),
            grid_clear: "#CECDC326".into(),
            grid_bold: "#CECDC342".into(),
        },
    ]
}

pub struct ThemeRegistry {
    themes_dir: PathBuf,
    themes: Vec<ThemePalette>,
}

impl ThemeRegistry {
    pub fn new(themes_dir: PathBuf) -> Self {
        let mut registry = Self {
            themes_dir,
            themes: builtin_themes(),
        };
        let _ = registry.reload_custom_themes();
        registry
    }

    pub fn themes_dir(&self) -> &PathBuf {
        &self.themes_dir
    }

    pub fn reload_custom_themes(&mut self) -> Vec<String> {
        self.themes = builtin_themes();
        let mut warnings = Vec::new();

        let entries = match fs::read_dir(&self.themes_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return warnings,
            Err(err) => {
                warnings.push(format!(
                    "Failed to read themes directory {}: {err}",
                    self.themes_dir.display()
                ));
                return warnings;
            }
        };

        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("json"))
                    .unwrap_or(false)
            })
            .collect();
        paths.sort();

        for path in paths {
            match fs::read_to_string(&path) {
                Ok(raw) => match serde_json::from_str::<ThemePalette>(&raw) {
                    Ok(theme) => self.upsert_theme(theme),
                    Err(err) => warnings.push(format!(
                        "Invalid theme JSON in {}: {err}",
                        path.display()
                    )),
                },
                Err(err) => warnings.push(format!(
                    "Failed to read theme file {}: {err}",
                    path.display()
                )),
            }
        }

        warnings
    }

    pub fn save_custom_theme(&mut self, theme: ThemePalette) -> std::io::Result<PathBuf> {
        fs::create_dir_all(&self.themes_dir)?;
        let slug = slugify_theme_name(&theme.name);
        let path = self.themes_dir.join(format!("{slug}.json"));
        let json = serde_json::to_string_pretty(&theme)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        fs::write(&path, json)?;
        self.upsert_theme(theme);
        Ok(path)
    }

    pub fn resolve(&self, name: &str) -> &ThemePalette {
        let needle = name.trim();
        if let Some(found) = self
            .themes
            .iter()
            .find(|theme| theme.name.eq_ignore_ascii_case(needle))
        {
            return found;
        }
        self.themes
            .iter()
            .find(|theme| theme.name == "Paper Cream")
            .unwrap_or(&self.themes[0])
    }

    pub fn resolve_for_space(
        &self,
        settings: &Settings,
        is_slotted: bool,
        system_dark: bool,
    ) -> &ThemePalette {
        if is_slotted {
            if let Some(slotted_name) = settings.slotted_theme.as_deref() {
                if !slotted_name.trim().is_empty() {
                    return self.resolve(slotted_name);
                }
            }
        }

        let use_dark = match settings.color_mode {
            ColorMode::Light => false,
            ColorMode::Dark => true,
            ColorMode::System => system_dark,
        };

        if use_dark {
            self.resolve(&settings.dark_theme)
        } else {
            self.resolve(&settings.light_theme)
        }
    }

    pub fn light_themes(&self) -> Vec<&ThemePalette> {
        self.themes
            .iter()
            .filter(|theme| !theme.is_dark_theme)
            .collect()
    }

    pub fn dark_themes(&self) -> Vec<&ThemePalette> {
        self.themes
            .iter()
            .filter(|theme| theme.is_dark_theme)
            .collect()
    }

    pub fn all_themes(&self) -> &[ThemePalette] {
        &self.themes
    }

    fn upsert_theme(&mut self, theme: ThemePalette) {
        if let Some(existing) = self
            .themes
            .iter_mut()
            .find(|item| item.name.eq_ignore_ascii_case(&theme.name))
        {
            *existing = theme;
        } else {
            self.themes.push(theme);
        }
    }
}

fn slugify_theme_name(name: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let trimmed = slug.trim_end_matches('-');
    if trimmed.is_empty() {
        "custom-theme".into()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parsing_supports_rgb_rgba_and_short_forms() {
        assert_eq!(parse_hex_rgba("#282828"), [0x28, 0x28, 0x28, 0xFF]);
        assert_eq!(parse_hex_rgba("EBDBB2"), [0xEB, 0xDB, 0xB2, 0xFF]);
        assert_eq!(parse_hex_rgba("#EBDBB226"), [0xEB, 0xDB, 0xB2, 0x26]);
        assert_eq!(parse_hex_rgba("#F80"), [0xFF, 0x88, 0x00, 0xFF]);
        assert_eq!(parse_hex_rgba("#F80C"), [0xFF, 0x88, 0x00, 0xCC]);
        assert_eq!(parse_hex_rgba("invalid"), [0, 0, 0, 255]);

        let c = hex_to_color("#FABD2F");
        assert_eq!(c, Color::srgba_u8(0xFA, 0xBD, 0x2F, 0xFF));

        let ca = hex_to_color_alpha("#FABD2F", 128);
        assert_eq!(ca, Color::srgba_u8(0xFA, 0xBD, 0x2F, 128));
    }

    #[test]
    fn builtin_themes_contain_all_ten_expected_palettes() {
        let themes = builtin_themes();
        assert_eq!(themes.len(), 11);
        let names: Vec<&str> = themes.iter().map(|t| t.name.as_str()).collect();
        for expected in [
            "Paper Cream",
            "Sakura Stationery",
            "Matcha Notebook",
            "Flexoki Light",
            "Shadow Moss",
            "Gruvbox",
            "Kyoto Ink",
            "Catppuccin Mocha",
            "Tokyo Night",
            "Nord",
            "Flexoki Dark",
        ] {
            assert!(names.contains(&expected), "missing theme {expected}");
        }
    }

    #[test]
    fn gruvbox_antinote_json_deserializes_cleanly() {
        let gruvbox_json = r##"{
            "name": "Gruvbox Community",
            "isDarkTheme": true,
            "background": "#282828",
            "backgroundFade": "#1d2021",
            "typeMain": "#ebdbb2",
            "typeSubtle": "#bdae93",
            "typeSubtlePlus": "#d5c4a1",
            "typeHighlight": "#fbf1c7",
            "typeLight": "#928374",
            "typeSuperlight": "#665c54",
            "typeHyperLight": "#3c3836",
            "typeReverse": "#282828",
            "accent1Main": "#fabd2f",
            "accent1Secondary": "#d79921",
            "accent1Tertiary": "#504945",
            "accent2Main": "#83a598",
            "accent2Secondary": "#458588",
            "accent3Main": "#b8bb26",
            "accent3Secondary": "#98971a",
            "accent4Main": "#d3869b",
            "accent4Secondary": "#b16286",
            "accent5Main": "#fe8019",
            "accent5Secondary": "#d65d0e",
            "gridSuperlight": "#ebdbb214",
            "gridClear": "#ebdbb226",
            "gridBold": "#ebdbb242"
        }"##;

        let parsed: ThemePalette = serde_json::from_str(gruvbox_json).unwrap();
        assert_eq!(parsed.name, "Gruvbox Community");
        assert!(parsed.is_dark_theme);
        assert_eq!(parsed.background, "#282828");
        assert_eq!(parsed.type_hyper_light, "#3c3836");
        assert_eq!(parsed.accent_for_keyword(KeywordKind::List), hex_to_color("#fabd2f"));
        assert_eq!(parsed.accent_for_keyword(KeywordKind::Math), hex_to_color("#83a598"));
        assert_eq!(parsed.grid_color(PaperOpacity::Clear), hex_to_color("#ebdbb226"));
    }

    #[test]
    fn registry_saves_reloads_and_resolves_for_space() {
        let dir = std::env::temp_dir().join(format!("rustnotes-themes-{}", uuid::Uuid::new_v4()));
        let mut reg = ThemeRegistry::new(dir.clone());
        assert_eq!(reg.light_themes().len(), 4);
        assert_eq!(reg.dark_themes().len(), 7);

        let mut custom = reg.resolve("Gruvbox").clone();
        custom.name = "My Midnight".into();
        custom.background = "#101218".into();
        let saved = reg.save_custom_theme(custom.clone()).unwrap();
        assert!(saved.exists());

        fs::write(dir.join("broken.json"), "{ not valid json").unwrap();
        let warnings = reg.reload_custom_themes();
        assert_eq!(warnings.len(), 1);
        assert_eq!(reg.resolve("my midnight").background, "#101218");

        let mut settings = Settings::default();
        settings.color_mode = ColorMode::System;
        assert_eq!(reg.resolve_for_space(&settings, false, false).name, "Paper Cream");
        assert_eq!(reg.resolve_for_space(&settings, false, true).name, "Shadow Moss");

        settings.slotted_theme = Some("My Midnight".into());
        assert_eq!(reg.resolve_for_space(&settings, true, false).name, "My Midnight");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn contrast_ink_achieves_wcag_aa_on_accent_and_neutral_fills() {
        let ratio = |a: Color, b: Color| -> f32 {
            let la = relative_luminance(a);
            let lb = relative_luminance(b);
            let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
            (hi + 0.05) / (lo + 0.05)
        };

        let sky = Color::srgb_u8(56, 190, 255);
        let sky_ink = contrast_ink(sky);
        assert_eq!(sky_ink, Color::srgb_u8(12, 24, 33));
        assert!(ratio(sky, sky_ink) >= 7.0);

        let deep_blue = Color::srgb_u8(0, 98, 204);
        let blue_ink = contrast_ink(deep_blue);
        assert_eq!(blue_ink, Color::WHITE);
        assert!(ratio(deep_blue, blue_ink) >= 5.5);

        let amber = Color::srgb_u8(245, 176, 42);
        let amber_ink = contrast_ink(amber);
        assert!(ratio(amber, amber_ink) >= 7.0);
    }

    #[test]
    fn wcag_aa_contrast_holds_for_paper_cream_and_shadow_moss_controls() {
        let themes = builtin_themes();
        for name in ["Paper Cream", "Shadow Moss"] {
            let t = themes
                .iter()
                .find(|p| p.name == name)
                .expect("builtin theme exists");
            let bg = hex_to_color(&t.background);
            let accent2 = hex_to_color(&t.accent2_main);
            let accent3 = hex_to_color(&t.accent3_main);

            // Active top-chrome Split pill & Search List/Grid toggle
            let pill_ratio = contrast_ratio(accent2, contrast_ink(accent2));
            assert!(
                pill_ratio >= 4.5,
                "{name}: active accent2 pill contrast {pill_ratio:.2}:1 < 4.5:1"
            );

            // Evaluated math result accent on note background
            let math_ratio = contrast_ratio(accent3, bg);
            assert!(
                math_ratio >= 4.5,
                "{name}: math accent3_main on background contrast {math_ratio:.2}:1 < 4.5:1"
            );
        }

        // Settings font badges (dark subtle on ctrl_bg)
        let dark_badge = contrast_ratio(Color::srgb_u8(174, 178, 182), Color::srgb_u8(56, 58, 60));
        assert!(dark_badge >= 4.5, "dark font badge contrast {dark_badge:.2}:1 < 4.5:1");

        // Light-mode inline image delete `×` on danger.alpha(0.14) over Paper Cream fade
        let paper = themes.iter().find(|p| p.name == "Paper Cream").unwrap();
        let card_bg = hex_to_color(&paper.background_fade);
        let danger = Color::srgb_u8(153, 20, 20);
        let blended_bg = card_bg.mix(danger, 0.14);
        let del_ratio = contrast_ratio(danger, blended_bg);
        assert!(del_ratio >= 4.5, "light inline delete contrast {del_ratio:.2}:1 < 4.5:1");
    }
}
