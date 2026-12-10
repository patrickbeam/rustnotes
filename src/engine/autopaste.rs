use crate::domain::settings::Settings;
use crate::engine::clipboard::transform_paste;

pub fn parse_autopaste_command(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.eq_ignore_ascii_case("paste") {
        return Some("\n".to_string());
    }
    if trimmed.len() >= 7 && trimmed[..5].eq_ignore_ascii_case("paste") {
        let rest = &trimmed[5..];
        if rest.starts_with('(') && rest.ends_with(')') {
            return Some(rest[1..rest.len() - 1].to_string());
        }
    }
    None
}

#[derive(Clone, Debug, Default)]
pub struct AutoPasteState {
    pub active: bool,
    pub delimiter: String,
    last_seen: Option<String>,
}

impl AutoPasteState {
    pub fn activate(&mut self, delimiter: String, seed_clipboard: Option<String>) {
        self.active = true;
        self.delimiter = delimiter;
        self.last_seen = seed_clipboard;
    }

    pub fn stop(&mut self) {
        self.active = false;
        self.delimiter.clear();
        self.last_seen = None;
    }

    pub fn toggle_from_line(&mut self, line: &str, seed_clipboard: Option<String>) -> bool {
        let Some(delim) = parse_autopaste_command(line) else {
            return false;
        };
        if self.active && self.delimiter == delim {
            self.stop();
            false
        } else {
            self.activate(delim, seed_clipboard);
            true
        }
    }

    pub fn on_clipboard_text(
        &mut self,
        raw: &str,
        is_code_note: bool,
        settings: &Settings,
    ) -> Option<String> {
        if !self.active || raw.is_empty() {
            return None;
        }
        if self.last_seen.as_deref() == Some(raw) {
            return None;
        }
        self.last_seen = Some(raw.to_string());
        let transformed = transform_paste(raw, is_code_note, false, settings);
        if transformed.is_empty() {
            None
        } else {
            Some(transformed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_autopaste_commands() {
        assert_eq!(parse_autopaste_command("paste"), Some("\n".into()));
        assert_eq!(parse_autopaste_command("  PASTE  "), Some("\n".into()));
        assert_eq!(parse_autopaste_command("paste(, )"), Some(", ".into()));
        assert_eq!(parse_autopaste_command("paste( | )"), Some(" | ".into()));
        assert_eq!(parse_autopaste_command("paste()"), Some(String::new()));
        assert_eq!(parse_autopaste_command("pasted"), None);
    }

    #[test]
    fn autopaste_state_toggles_deduplicates_and_transforms() {
        let settings = Settings::default();
        let mut state = AutoPasteState::default();

        assert!(state.toggle_from_line("paste(, )", Some("initial".into())));
        assert!(state.active);
        assert_eq!(state.delimiter, ", ");

        // Seed clipboard is ignored
        assert_eq!(state.on_clipboard_text("initial", false, &settings), None);

        // New clipboard text is transformed and emitted once
        assert_eq!(
            state.on_clipboard_text("  - item one", false, &settings),
            Some("item one".into())
        );
        assert_eq!(
            state.on_clipboard_text("  - item one", false, &settings),
            None
        );

        // Code notes keep raw clipboard text
        assert_eq!(
            state.on_clipboard_text("  - raw", true, &settings),
            Some("  - raw".into())
        );

        // Same command toggles off
        assert!(!state.toggle_from_line("paste(, )", None));
        assert!(!state.active);
        assert_eq!(state.on_clipboard_text("anything", false, &settings), None);
    }
}
