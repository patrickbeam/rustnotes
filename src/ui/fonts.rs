use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId};

pub const MONO_BOLD_FAMILY: &str = "mono_bold";
pub const MONO_ITALIC_FAMILY: &str = "mono_italic";
pub const MONO_BOLD_ITALIC_FAMILY: &str = "mono_bold_italic";

const MESLO_REGULAR: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-Regular.ttf");
const MESLO_BOLD: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-Bold.ttf");
const MESLO_ITALIC: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-Italic.ttf");
const MESLO_BOLD_ITALIC: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-BoldItalic.ttf");

/// Build egui `FontDefinitions` using Meslo LG M (the open-source Menlo counterpart
/// matching AntiNote for Mac) with dedicated Regular, Bold, Italic, and Bold Italic faces.
pub fn build_font_definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();

    fonts.font_data.insert(
        "meslo_regular".to_owned(),
        Arc::new(FontData::from_static(MESLO_REGULAR)),
    );
    fonts.font_data.insert(
        "meslo_bold".to_owned(),
        Arc::new(FontData::from_static(MESLO_BOLD)),
    );
    fonts.font_data.insert(
        "meslo_italic".to_owned(),
        Arc::new(FontData::from_static(MESLO_ITALIC)),
    );
    fonts.font_data.insert(
        "meslo_bold_italic".to_owned(),
        Arc::new(FontData::from_static(MESLO_BOLD_ITALIC)),
    );

    let fallback_tail: Vec<String> = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let with_fallbacks = |primary: &str, secondary: Option<&str>| -> Vec<String> {
        let mut chain = Vec::with_capacity(fallback_tail.len() + 2);
        chain.push(primary.to_owned());
        if let Some(sec) = secondary {
            chain.push(sec.to_owned());
        }
        for name in &fallback_tail {
            if name != primary && Some(name.as_str()) != secondary {
                chain.push(name.clone());
            }
        }
        chain
    };

    fonts.families.insert(
        FontFamily::Monospace,
        with_fallbacks("meslo_regular", None),
    );
    fonts.families.insert(
        FontFamily::Name(MONO_BOLD_FAMILY.into()),
        with_fallbacks("meslo_bold", Some("meslo_regular")),
    );
    fonts.families.insert(
        FontFamily::Name(MONO_ITALIC_FAMILY.into()),
        with_fallbacks("meslo_italic", Some("meslo_regular")),
    );
    fonts.families.insert(
        FontFamily::Name(MONO_BOLD_ITALIC_FAMILY.into()),
        with_fallbacks("meslo_bold_italic", Some("meslo_regular")),
    );

    fonts
}

/// Install the bundled Meslo LG M font family into the egui context.
pub fn install_fonts(ctx: &egui::Context) {
    ctx.set_fonts(build_font_definitions());
}

/// Select the appropriate Meslo LG M `FontId` for note text.
pub fn note_font_id(size: f32, bold: bool, italic: bool) -> FontId {
    let family = match (bold, italic) {
        (false, false) => FontFamily::Monospace,
        (true, false) => FontFamily::Name(MONO_BOLD_FAMILY.into()),
        (false, true) => FontFamily::Name(MONO_ITALIC_FAMILY.into()),
        (true, true) => FontFamily::Name(MONO_BOLD_ITALIC_FAMILY.into()),
    };
    FontId::new(size, family)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_definitions_register_all_meslo_weights_with_fallbacks() {
        let defs = build_font_definitions();
        for key in [
            "meslo_regular",
            "meslo_bold",
            "meslo_italic",
            "meslo_bold_italic",
        ] {
            assert!(defs.font_data.contains_key(key), "missing font data {key}");
        }

        assert_eq!(
            defs.families
                .get(&FontFamily::Monospace)
                .and_then(|v| v.first())
                .map(String::as_str),
            Some("meslo_regular")
        );
        assert_eq!(
            defs.families
                .get(&FontFamily::Name(MONO_BOLD_FAMILY.into()))
                .and_then(|v| v.first())
                .map(String::as_str),
            Some("meslo_bold")
        );
        assert_eq!(
            defs.families
                .get(&FontFamily::Name(MONO_ITALIC_FAMILY.into()))
                .and_then(|v| v.first())
                .map(String::as_str),
            Some("meslo_italic")
        );
        assert_eq!(
            defs.families
                .get(&FontFamily::Name(MONO_BOLD_ITALIC_FAMILY.into()))
                .and_then(|v| v.first())
                .map(String::as_str),
            Some("meslo_bold_italic")
        );
    }

    #[test]
    fn note_font_id_selects_matching_family_for_style_flags() {
        assert_eq!(note_font_id(16.0, false, false).family, FontFamily::Monospace);
        assert_eq!(
            note_font_id(16.0, true, false).family,
            FontFamily::Name(MONO_BOLD_FAMILY.into())
        );
        assert_eq!(
            note_font_id(16.0, false, true).family,
            FontFamily::Name(MONO_ITALIC_FAMILY.into())
        );
        assert_eq!(
            note_font_id(16.0, true, true).family,
            FontFamily::Name(MONO_BOLD_ITALIC_FAMILY.into())
        );
    }
}
