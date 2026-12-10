use crate::domain::settings::Settings;
use crate::engine::markdown::{classify_line, LineKind};

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn fenced_block_at_cursor(content: &str, cursor_byte: usize) -> Option<String> {
    let mut in_fence = false;
    let mut block_start_byte = 0usize;
    let mut body_start_byte = 0usize;
    let mut offset = 0usize;

    for raw_line in content.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let line_end = offset + raw_line.len();
        if classify_line(line) == LineKind::CodeFence {
            if !in_fence {
                in_fence = true;
                block_start_byte = offset;
                body_start_byte = (line_end + 1).min(content.len());
            } else {
                let block_end_byte = line_end;
                if cursor_byte >= block_start_byte && cursor_byte <= block_end_byte {
                    let body_end = offset.saturating_sub(1).max(body_start_byte);
                    if body_start_byte >= offset {
                        return Some(String::new());
                    }
                    let slice = &content[body_start_byte..body_end];
                    return Some(slice.strip_suffix('\r').unwrap_or(slice).to_string());
                }
                in_fence = false;
            }
        }
        offset = line_end + 1;
    }

    if in_fence && cursor_byte >= block_start_byte {
        if body_start_byte >= content.len() {
            return Some(String::new());
        }
        return Some(content[body_start_byte..].to_string());
    }

    None
}

fn inline_code_at_cursor(content: &str, cursor_byte: usize) -> Option<String> {
    let line_start = content[..cursor_byte]
        .rfind('\n')
        .map_or(0, |idx| idx + 1);
    let line_end = content[cursor_byte..]
        .find('\n')
        .map_or(content.len(), |rel| cursor_byte + rel);
    let line = &content[line_start..line_end];
    let rel_cursor = cursor_byte - line_start;

    let mut i = 0;
    while i < line.len() {
        if let Some(open_rel) = line[i..].find('`') {
            let open = i + open_rel;
            if let Some(close_rel) = line[open + 1..].find('`') {
                let close = open + 1 + close_rel;
                if rel_cursor >= open && rel_cursor <= close {
                    return Some(line[open + 1..close].to_string());
                }
                i = close + 1;
            } else {
                break;
            }
        } else {
            break;
        }
    }
    None
}

fn strip_first_line_keyword(content: &str, is_code_note: bool, settings: &Settings) -> String {
    if !settings.enable_keywords || !settings.skip_keywords_on_copy {
        return content.to_string();
    }

    let (first_line, rest) = match content.find('\n') {
        Some(idx) => (&content[..idx], Some(&content[idx + 1..])),
        None => (content, None),
    };
    let clean_first = first_line.strip_suffix('\r').unwrap_or(first_line);

    let (before_colon, after_colon) = match clean_first.find(':') {
        Some(idx) => (&clean_first[..idx], Some(clean_first[idx + 1..].trim())),
        None => (clean_first, None),
    };

    let keyword_token = before_colon.split_whitespace().next().unwrap_or("");
    if settings.keyword_aliases.resolve(keyword_token).is_none() {
        return content.to_string();
    }

    if is_code_note {
        return rest.unwrap_or("").to_string();
    }

    match (after_colon.filter(|t| !t.is_empty()), rest) {
        (Some(title), Some(body)) => format!("{title}\n{body}"),
        (Some(title), None) => title.to_string(),
        (None, Some(body)) => body.to_string(),
        (None, None) => String::new(),
    }
}

fn postprocess_copied_text(text: &str, is_list_note: bool, settings: &Settings) -> String {
    let trigger = settings.list_check_trigger.as_str();
    let strip_trigger = !trigger.is_empty();
    let strip_markers = settings.skip_checkboxes_and_bullets_on_copy;
    let uncheck_items = settings.copy_list_items_unchecked;

    if !strip_trigger && !strip_markers && !uncheck_items {
        return text.to_string();
    }

    let mut out_lines = Vec::new();
    for raw_line in text.split('\n') {
        let mut line = raw_line.strip_suffix('\r').unwrap_or(raw_line).to_string();

        if strip_trigger && (is_list_note || line.ends_with(trigger)) {
            if let Some(before) = line.strip_suffix(trigger) {
                line = before.trim_end_matches([' ', '\t']).to_string();
            }
        }

        let indent_len = line.len() - line.trim_start_matches([' ', '\t']).len();
        let indent = &line[..indent_len];
        let rest = &line[indent_len..];

        if strip_markers {
            const STRIP_PREFIXES: &[&str] = &[
                "- [ ] ", "- [x] ", "- [X] ", "[ ] ", "[] ", "[x] ", "[X] ", "- ",
            ];
            let mut stripped = rest;
            for &prefix in STRIP_PREFIXES {
                if let Some(after) = rest.strip_prefix(prefix) {
                    stripped = after;
                    break;
                }
            }
            line = format!("{indent}{stripped}");
        } else if uncheck_items {
            if let Some(after) = rest
                .strip_prefix("- [x] ")
                .or_else(|| rest.strip_prefix("- [X] "))
            {
                line = format!("{indent}- [ ] {after}");
            } else if let Some(after) = rest
                .strip_prefix("[x] ")
                .or_else(|| rest.strip_prefix("[X] "))
            {
                line = format!("{indent}[] {after}");
            }
        }

        out_lines.push(line);
    }

    out_lines.join("\n")
}

pub fn prepare_copy(
    content: &str,
    selection: Option<(usize, usize)>,
    cursor_byte: usize,
    is_code_note: bool,
    is_list_note: bool,
    settings: &Settings,
) -> String {
    if let Some((a, b)) = selection {
        let start = clamp_char_boundary(content, a);
        let end = clamp_char_boundary(content, b);
        if start < end {
            let slice = &content[start..end];
            if is_code_note {
                return slice.to_string();
            }
            return postprocess_copied_text(slice, is_list_note, settings);
        }
    }

    let cursor = clamp_char_boundary(content, cursor_byte);

    if let Some(code_block) = fenced_block_at_cursor(content, cursor) {
        return code_block;
    }

    if is_code_note {
        return strip_first_line_keyword(content, true, settings);
    }

    if let Some(inline_code) = inline_code_at_cursor(content, cursor) {
        return inline_code;
    }

    let whole = strip_first_line_keyword(content, false, settings);
    postprocess_copied_text(&whole, is_list_note, settings)
}

pub fn cut_current_line(content: &str, cursor_byte: usize) -> (String, String, usize) {
    if content.is_empty() {
        return (String::new(), String::new(), 0);
    }
    let cursor = clamp_char_boundary(content, cursor_byte);
    let line_start = content[..cursor].rfind('\n').map_or(0, |idx| idx + 1);
    let line_end = content[cursor..]
        .find('\n')
        .map_or(content.len(), |rel| cursor + rel);

    let cut_line = content[line_start..line_end].to_string();

    if line_end < content.len() {
        let mut new_content = String::with_capacity(content.len() - (line_end - line_start + 1));
        new_content.push_str(&content[..line_start]);
        new_content.push_str(&content[line_end + 1..]);
        (new_content, cut_line, line_start)
    } else if line_start > 0 {
        let new_content = content[..line_start - 1].to_string();
        let new_cursor = line_start - 1;
        (new_content, cut_line, new_cursor)
    } else {
        (String::new(), cut_line, 0)
    }
}

fn strip_markdown_inline(line: &str) -> String {
    let mut s = line.to_string();
    // Strip markdown links [label](url) -> label
    while let Some(open_br) = s.find('[') {
        let Some(close_br_rel) = s[open_br + 1..].find("](") else {
            break;
        };
        let close_br = open_br + 1 + close_br_rel;
        let Some(close_paren_rel) = s[close_br + 2..].find(')') else {
            break;
        };
        let close_paren = close_br + 2 + close_paren_rel;
        let label = s[open_br + 1..close_br].to_string();
        s.replace_range(open_br..=close_paren, &label);
    }

    for token in ["***", "**", "__", "~~", "`"] {
        s = s.replace(token, "");
    }

    // Strip single `*` wrappers
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '*' {
            if let Some(close) = chars[i + 1..].iter().position(|&c| c == '*') {
                if close > 0 {
                    for &c in &chars[i + 1..i + 1 + close] {
                        out.push(c);
                    }
                    i += close + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn transform_paste(
    raw: &str,
    is_code_note: bool,
    raw_bypass: bool,
    settings: &Settings,
) -> String {
    if raw_bypass || is_code_note {
        return raw.to_string();
    }

    let normalized = raw.replace("\r\n", "\n");
    let mut result = Vec::new();

    for line in normalized.split('\n') {
        let mut s = line.to_string();

        if settings.strip_leading_spaces_on_paste {
            s = s.trim_start_matches([' ', '\t']).to_string();
        }

        let indent_len = s.len() - s.trim_start_matches([' ', '\t']).len();
        let indent = s[..indent_len].to_string();
        let mut rest = s[indent_len..].to_string();

        if settings.strip_bullets_on_paste {
            const BULLETS: &[&str] = &[
                "- [ ] ", "- [x] ", "- [X] ", "- ", "* ", "+ ", "• ", "◦ ", "▪ ",
            ];
            for &b in BULLETS {
                if let Some(after) = rest.strip_prefix(b) {
                    rest = after.to_string();
                    break;
                }
            }
        }

        if settings.strip_list_numbers_on_paste {
            let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0 {
                let tail = &rest[digits..];
                if let Some(after) = tail.strip_prefix(". ").or_else(|| tail.strip_prefix(") ")) {
                    rest = after.to_string();
                }
            }
        }

        if settings.strip_markdown_on_paste {
            let hashes = rest.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hashes) {
                if let Some(after) = rest[hashes..].strip_prefix(' ') {
                    rest = after.to_string();
                }
            }
            if let Some(after) = rest.strip_prefix("> ") {
                rest = after.to_string();
            }
            rest = strip_markdown_inline(&rest);
        }

        let final_line = format!("{indent}{rest}");
        if settings.strip_empty_lines_on_paste && final_line.trim().is_empty() {
            continue;
        }
        result.push(final_line);
    }

    result.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_copy_handles_selection_fences_inline_code_and_keywords() {
        let settings = Settings::default();
        let note = "list: Tasks\n[] Buy milk /x\n[x] Ship it\n`let x = 1;`\n```rs\nfn main() {}\n```";

        // Selection preserves raw slice (with trigger stripped in list note)
        let sel_start = note.find("Ship").unwrap();
        let sel_end = sel_start + 7;
        assert_eq!(
            prepare_copy(note, Some((sel_start, sel_end)), 0, false, true, &settings),
            "Ship it"
        );

        // Inside fenced code block
        let fence_cursor = note.find("fn main").unwrap();
        assert_eq!(
            prepare_copy(note, None, fence_cursor, false, true, &settings),
            "fn main() {}"
        );

        // Inside inline backticks
        let inline_cursor = note.find("let x").unwrap();
        assert_eq!(
            prepare_copy(note, None, inline_cursor, false, true, &settings),
            "let x = 1;"
        );

        // Whole note: keeps `: Tasks` as `Tasks`, strips `/x`
        let whole = prepare_copy(note, None, 0, false, true, &settings);
        assert!(whole.starts_with("Tasks\n[] Buy milk\n[x] Ship it"));
    }

    #[test]
    fn prepare_copy_respects_code_note_and_checkbox_copy_settings() {
        let mut settings = Settings::default();
        let code_note = "code rust\nfn hi() {}";
        assert_eq!(
            prepare_copy(code_note, None, 0, true, false, &settings),
            "fn hi() {}"
        );

        let list_note = "list\n[x] Done\n- Bullet";
        settings.copy_list_items_unchecked = true;
        assert_eq!(
            prepare_copy(list_note, None, 0, false, true, &settings),
            "[] Done\n- Bullet"
        );

        settings.skip_checkboxes_and_bullets_on_copy = true;
        assert_eq!(
            prepare_copy(list_note, None, 0, false, true, &settings),
            "Done\nBullet"
        );
    }

    #[test]
    fn cut_current_line_handles_first_middle_and_last() {
        let (nc, cut, cur) = cut_current_line("first\nsecond\nthird", 8);
        assert_eq!(cut, "second");
        assert_eq!(nc, "first\nthird");
        assert_eq!(cur, 6);

        let (nc2, cut2, cur2) = cut_current_line("first\nlast", 8);
        assert_eq!(cut2, "last");
        assert_eq!(nc2, "first");
        assert_eq!(cur2, 5);
    }

    #[test]
    fn transform_paste_applies_settings_and_bypasses_for_code_or_raw() {
        let settings = Settings {
            strip_markdown_on_paste: true,
            strip_empty_lines_on_paste: true,
            ..Settings::default()
        };

        let raw = "  - **one**\n\n  2. [link](https://example.com)\n  ### Title";
        assert_eq!(
            transform_paste(raw, false, false, &settings),
            "one\nlink\nTitle"
        );
        assert_eq!(transform_paste(raw, true, false, &settings), raw);
        assert_eq!(transform_paste(raw, false, true, &settings), raw);
    }
}
