use crate::domain::settings::Settings;
use crate::engine::markdown::{find_code_fence_blocks_detailed, parse_inline_slice};

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn fenced_block_at_cursor(content: &str, cursor_byte: usize) -> Option<String> {
    for block in find_code_fence_blocks_detailed(content) {
        if cursor_byte >= block.start_byte && cursor_byte <= block.end_byte {
            if block.body_start_byte >= block.body_end_byte {
                return Some(String::new());
            }
            return Some(content[block.body_start_byte..block.body_end_byte].to_string());
        }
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
    let clean_end = content[line_start..line_end]
        .strip_suffix('\r')
        .map_or(line_end, |clean| line_start + clean.len());
    let line = &content[line_start..clean_end];

    let parsed = parse_inline_slice(line, line_start, 0);
    for (outer, inner) in parsed.code_spans {
        if cursor_byte >= outer.start && cursor_byte < outer.end {
            let mut text = &content[inner];
            if text.len() >= 2
                && text.starts_with(' ')
                && text.ends_with(' ')
                && !text.bytes().all(|b| b == b' ')
            {
                text = &text[1..text.len() - 1];
            }
            return Some(text.to_string());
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
    let parsed = parse_inline_slice(line, 0, 0);
    let mut out = String::with_capacity(line.len());
    for span in parsed.spans {
        out.push_str(&span.text);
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

    #[test]
    fn prepare_copy_handles_tilde_and_four_backtick_fences_and_multi_backtick_inline_code() {
        let settings = Settings::default();
        let note = concat!(
            "~~~py\n",
            "~~~not_closing\n",
            "print(1)\n",
            "~~~\n",
            "````md\n",
            "```rs\n",
            "let x = 1;\n",
            "```\n",
            "````\n",
            "use ``let x = `a`;`` here"
        );

        let tilde_cursor = note.find("print(1)").unwrap();
        assert_eq!(
            prepare_copy(note, None, tilde_cursor, false, false, &settings),
            "~~~not_closing\nprint(1)"
        );

        let four_bt_cursor = note.find("let x = 1").unwrap();
        assert_eq!(
            prepare_copy(note, None, four_bt_cursor, false, false, &settings),
            "```rs\nlet x = 1;\n```"
        );

        let inline_cursor = note.find("let x = `a`").unwrap();
        assert_eq!(
            prepare_copy(note, None, inline_cursor, false, false, &settings),
            "let x = `a`;"
        );
    }

    #[test]
    fn strip_markdown_on_paste_preserves_arithmetic_and_strips_formatting() {
        let settings = Settings {
            strip_markdown_on_paste: true,
            ..Settings::default()
        };
        let raw = r"2 * 3 * 4 = 24 and **bold** and \*escaped\* and ``let x = `a`;`` and [Docs](https://example.com)";
        assert_eq!(
            transform_paste(raw, false, false, &settings),
            "2 * 3 * 4 = 24 and bold and *escaped* and let x = `a`; and Docs"
        );
    }
}
