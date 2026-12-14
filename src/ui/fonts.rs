use rune::tok::TextStyle;

const MESLO_REGULAR: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-Regular.ttf");
const MESLO_BOLD: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-Bold.ttf");
const MESLO_ITALIC: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-Italic.ttf");
const MESLO_BOLD_ITALIC: &[u8] = include_bytes!("../../assets/fonts/MesloLGM-BoldItalic.ttf");

/// Bundled Meslo LG M font faces (Regular, Bold, Italic, Bold Italic) registered in Rune's
/// `AppSpec::fonts` to match AntiNote for Mac typography.
pub const APP_FONTS: &[&[u8]] = &[MESLO_REGULAR, MESLO_BOLD, MESLO_ITALIC, MESLO_BOLD_ITALIC];

/// Sans and mono CSS family stacks for `AppSpec::families`.
pub const APP_FAMILIES: (&str, &str) = ("Meslo LG M", "Meslo LG M");

/// Build a `TextStyle` for note body text in Meslo LG M.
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
}
