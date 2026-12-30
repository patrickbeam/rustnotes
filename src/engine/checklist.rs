use crate::domain::settings::{CheckedItemAction, ListStyle, Settings};
use crate::engine::markdown::{
    classify_line, find_code_fence_blocks_detailed, CodeFenceBlock, LineKind, ParsedDocument,
    ParsedLine,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineMarkerKind {
    Checkbox { checked: bool },
    Bullet,
    Numbered { number: usize, display_label: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedListLine {
    pub line_index: usize,
    pub indent_level: usize,
    pub marker: Option<LineMarkerKind>,
    pub text: String,
    pub is_comment: bool,
    pub is_heading: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawMarkerKind {
    Checkbox { checked: bool, dashed: bool },
    Bullet,
    Numbered { number: usize },
}

struct RawMarker<'a> {
    kind: RawMarkerKind,
    prefix: &'a str,
    text: &'a str,
}

fn split_lines(content: &str) -> Vec<&str> {
    if content.is_empty() {
        Vec::new()
    } else {
        content
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .collect()
    }
}

fn split_indent(line: &str) -> (usize, &str, &str) {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut level = 0;
    let mut spaces = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\t' => {
                level += 1 + spaces / 2;
                spaces = 0;
                i += 1;
            }
            b' ' => {
                spaces += 1;
                i += 1;
            }
            _ => break,
        }
    }
    level += spaces / 2;
    (level, &line[..i], &line[i..])
}

fn is_non_list_rest(rest: &str) -> bool {
    rest.trim().is_empty()
        || matches!(
            classify_line(rest),
            LineKind::Heading(_)
                | LineKind::Comment
                | LineKind::BlockQuote
                | LineKind::HorizontalRule
                | LineKind::CodeFence
                | LineKind::TableHeader
                | LineKind::TableDelimiter
                | LineKind::TableRow
        )
}

fn is_line_in_code_fence(fences: &[CodeFenceBlock], line_index: usize) -> bool {
    fences
        .iter()
        .any(|b| line_index >= b.start_line && line_index <= b.end_line)
}

fn parse_raw_marker(rest: &str) -> Option<RawMarker<'_>> {
    const CHECKBOX_PREFIXES: &[(&str, bool, bool)] = &[
        ("- [ ] ", false, true),
        ("- [x] ", true, true),
        ("- [X] ", true, true),
        ("[ ] ", false, false),
        ("[] ", false, false),
        ("[x] ", true, false),
        ("[X] ", true, false),
    ];
    for &(prefix, checked, dashed) in CHECKBOX_PREFIXES {
        if let Some(text) = rest.strip_prefix(prefix) {
            return Some(RawMarker {
                kind: RawMarkerKind::Checkbox { checked, dashed },
                prefix,
                text,
            });
        }
    }

    const EXACT_CHECKBOXES: &[(&str, bool, bool)] = &[
        ("- [ ]", false, true),
        ("- [x]", true, true),
        ("- [X]", true, true),
        ("[ ]", false, false),
        ("[]", false, false),
        ("[x]", true, false),
        ("[X]", true, false),
    ];
    for &(exact, checked, dashed) in EXACT_CHECKBOXES {
        if rest == exact {
            return Some(RawMarker {
                kind: RawMarkerKind::Checkbox { checked, dashed },
                prefix: exact,
                text: "",
            });
        }
    }

    for prefix in ["- ", "* ", "+ "] {
        if let Some(text) = rest.strip_prefix(prefix) {
            return Some(RawMarker {
                kind: RawMarkerKind::Bullet,
                prefix,
                text,
            });
        }
    }

    let digit_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_len > 0 {
        let after_digits = &rest[digit_len..];
        if let Some(text) = after_digits.strip_prefix(". ") {
            if let Ok(number) = rest[..digit_len].parse::<usize>() {
                return Some(RawMarker {
                    kind: RawMarkerKind::Numbered { number },
                    prefix: &rest[..digit_len + 2],
                    text,
                });
            }
        }
    }

    None
}

fn to_alpha(mut n: usize) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let mut chars = Vec::new();
    while n > 0 {
        n -= 1;
        let ch = (b'a' + (n % 26) as u8) as char;
        chars.push(ch);
        n /= 26;
    }
    chars.reverse();
    chars.into_iter().collect()
}

fn to_roman_lower(mut n: usize) -> String {
    if n == 0 {
        return "0".to_string();
    }
    const TABLE: &[(usize, &str)] = &[
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for &(val, sym) in TABLE {
        while n >= val {
            out.push_str(sym);
            n -= val;
        }
    }
    out
}

pub(crate) fn format_numbered_label(number: usize, indent_level: usize) -> String {
    match indent_level {
        0 => format!("{number}."),
        1 => format!("{}.", to_alpha(number)),
        _ => format!("{}.", to_roman_lower(number)),
    }
}

/// Parse a single non-fence, non-code line when neither the old nor new line participates in
/// numbered list sequencing. Returns `None` if numbered list state might be affected (caller
/// should fall back to a full `parse_list_lines_with_fences`).
pub(crate) fn parse_single_non_numbered_list_line(
    clean_line: &str,
    line_index: usize,
    is_list_keyword: bool,
    settings: &Settings,
) -> Option<ParsedListLine> {
    if is_list_keyword && line_index == 0 {
        return None;
    }
    let (indent_level, _indent, rest) = split_indent(clean_line);
    let rest_kind = classify_line(rest);
    if rest_kind == LineKind::CodeFence {
        return None;
    }
    let is_comment = rest_kind == LineKind::Comment;
    let is_heading = matches!(rest_kind, LineKind::Heading(_));
    if rest.trim().is_empty() || rest_kind != LineKind::Normal {
        return Some(ParsedListLine {
            line_index,
            indent_level,
            marker: None,
            text: rest.to_string(),
            is_comment,
            is_heading,
        });
    }

    if let Some(raw) = parse_raw_marker(rest) {
        match raw.kind {
            RawMarkerKind::Checkbox { checked, .. }
                if settings.auto_checkboxes || is_list_keyword =>
            {
                return Some(ParsedListLine {
                    line_index,
                    indent_level,
                    marker: Some(LineMarkerKind::Checkbox { checked }),
                    text: raw.text.to_string(),
                    is_comment,
                    is_heading,
                });
            }
            RawMarkerKind::Bullet if settings.auto_bullets || is_list_keyword => {
                return Some(ParsedListLine {
                    line_index,
                    indent_level,
                    marker: Some(LineMarkerKind::Bullet),
                    text: raw.text.to_string(),
                    is_comment,
                    is_heading,
                });
            }
            RawMarkerKind::Numbered { .. } if settings.auto_numbered_lists || is_list_keyword => {
                return None;
            }
            _ => {}
        }
    }

    if is_list_keyword {
        let marker = match settings.default_list_style {
            ListStyle::Checkboxes => LineMarkerKind::Checkbox { checked: false },
            ListStyle::Bullets => LineMarkerKind::Bullet,
            ListStyle::Numbered => return None,
        };
        Some(ParsedListLine {
            line_index,
            indent_level,
            marker: Some(marker),
            text: rest.to_string(),
            is_comment,
            is_heading,
        })
    } else {
        Some(ParsedListLine {
            line_index,
            indent_level,
            marker: None,
            text: rest.to_string(),
            is_comment,
            is_heading,
        })
    }
}

pub fn parse_list_lines(
    content: &str,
    is_list_keyword: bool,
    is_code_keyword: bool,
    settings: &Settings,
) -> Vec<ParsedListLine> {
    if content.is_empty() {
        return Vec::new();
    }
    let fences = if is_code_keyword {
        Vec::new()
    } else {
        find_code_fence_blocks_detailed(content)
    };
    parse_list_lines_with_fences(content, is_list_keyword, is_code_keyword, settings, &fences)
}

pub fn parse_list_lines_with_doc(
    content: &str,
    is_list_keyword: bool,
    is_code_keyword: bool,
    settings: &Settings,
    doc: &ParsedDocument,
) -> Vec<ParsedListLine> {
    parse_list_lines_internal(
        content,
        is_list_keyword,
        is_code_keyword,
        settings,
        &doc.fences,
        Some(&doc.lines),
    )
}

pub fn parse_list_lines_with_fences(
    content: &str,
    is_list_keyword: bool,
    is_code_keyword: bool,
    settings: &Settings,
    fences: &[CodeFenceBlock],
) -> Vec<ParsedListLine> {
    parse_list_lines_internal(
        content,
        is_list_keyword,
        is_code_keyword,
        settings,
        fences,
        None,
    )
}

fn parse_list_lines_internal(
    content: &str,
    is_list_keyword: bool,
    is_code_keyword: bool,
    settings: &Settings,
    fences: &[CodeFenceBlock],
    doc_lines: Option<&[ParsedLine]>,
) -> Vec<ParsedListLine> {
    if content.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut implicit_num_stack: Vec<(usize, usize)> = Vec::new();
    let mut fence_cursor = 0usize;

    for (line_index, raw_line) in content.split('\n').enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let (indent_level, _indent, rest) = split_indent(line);

        if is_code_keyword {
            let rest_kind = classify_line(rest);
            out.push(ParsedListLine {
                line_index,
                indent_level,
                marker: None,
                text: rest.to_string(),
                is_comment: rest_kind == LineKind::Comment,
                is_heading: matches!(rest_kind, LineKind::Heading(_)),
            });
            continue;
        }

        if is_list_keyword && line_index == 0 {
            implicit_num_stack.clear();
            let rest_kind = classify_line(rest);
            out.push(ParsedListLine {
                line_index,
                indent_level,
                marker: None,
                text: rest.to_string(),
                is_comment: rest_kind == LineKind::Comment,
                is_heading: matches!(rest_kind, LineKind::Heading(_)),
            });
            continue;
        }

        while fence_cursor < fences.len() && fences[fence_cursor].end_line < line_index {
            fence_cursor += 1;
        }
        let in_fence = fence_cursor < fences.len()
            && line_index >= fences[fence_cursor].start_line
            && line_index <= fences[fence_cursor].end_line;
        let is_table_line = doc_lines
            .and_then(|lines| lines.get(line_index))
            .is_some_and(|l| l.kind.is_table());
        if in_fence || is_table_line {
            implicit_num_stack.clear();
            out.push(ParsedListLine {
                line_index,
                indent_level,
                marker: None,
                text: rest.to_string(),
                is_comment: false,
                is_heading: false,
            });
            continue;
        }

        let rest_kind = classify_line(rest);
        let is_comment = rest_kind == LineKind::Comment;
        let is_heading = matches!(rest_kind, LineKind::Heading(_));
        if rest.trim().is_empty() || rest_kind != LineKind::Normal {
            implicit_num_stack.clear();
            out.push(ParsedListLine {
                line_index,
                indent_level,
                marker: None,
                text: rest.to_string(),
                is_comment,
                is_heading,
            });
            continue;
        }

        let explicit = parse_raw_marker(rest).and_then(|raw| match raw.kind {
            RawMarkerKind::Checkbox { checked, .. }
                if settings.auto_checkboxes || is_list_keyword =>
            {
                Some((LineMarkerKind::Checkbox { checked }, raw.text))
            }
            RawMarkerKind::Bullet if settings.auto_bullets || is_list_keyword => {
                Some((LineMarkerKind::Bullet, raw.text))
            }
            RawMarkerKind::Numbered { number }
                if settings.auto_numbered_lists || is_list_keyword =>
            {
                while implicit_num_stack
                    .last()
                    .is_some_and(|&(lvl, _)| lvl > indent_level)
                {
                    implicit_num_stack.pop();
                }
                if let Some(top) = implicit_num_stack
                    .last_mut()
                    .filter(|(lvl, _)| *lvl == indent_level)
                {
                    top.1 = number + 1;
                } else {
                    implicit_num_stack.push((indent_level, number + 1));
                }
                let display_label = format_numbered_label(number, indent_level);
                Some((
                    LineMarkerKind::Numbered {
                        number,
                        display_label,
                    },
                    raw.text,
                ))
            }
            _ => None,
        });

        if let Some((marker, text)) = explicit {
            out.push(ParsedListLine {
                line_index,
                indent_level,
                marker: Some(marker),
                text: text.to_string(),
                is_comment,
                is_heading,
            });
            continue;
        }

        if is_list_keyword {
            let marker = match settings.default_list_style {
                ListStyle::Checkboxes => LineMarkerKind::Checkbox { checked: false },
                ListStyle::Bullets => LineMarkerKind::Bullet,
                ListStyle::Numbered => {
                    while implicit_num_stack
                        .last()
                        .is_some_and(|&(lvl, _)| lvl > indent_level)
                    {
                        implicit_num_stack.pop();
                    }
                    let number = if let Some(top) = implicit_num_stack
                        .last_mut()
                        .filter(|(lvl, _)| *lvl == indent_level)
                    {
                        let n = top.1;
                        top.1 += 1;
                        n
                    } else {
                        implicit_num_stack.push((indent_level, 2));
                        1
                    };
                    LineMarkerKind::Numbered {
                        number,
                        display_label: format_numbered_label(number, indent_level),
                    }
                }
            };
            out.push(ParsedListLine {
                line_index,
                indent_level,
                marker: Some(marker),
                text: rest.to_string(),
                is_comment,
                is_heading,
            });
        } else {
            implicit_num_stack.clear();
            out.push(ParsedListLine {
                line_index,
                indent_level,
                marker: None,
                text: rest.to_string(),
                is_comment,
                is_heading,
            });
        }
    }

    out
}

fn is_list_group_member(
    line: &str,
    line_index: usize,
    is_list_keyword: bool,
    fences: &[CodeFenceBlock],
    settings: &Settings,
) -> bool {
    if is_list_keyword && line_index == 0 {
        return false;
    }
    if is_line_in_code_fence(fences, line_index) {
        return false;
    }
    let (_lvl, _indent, rest) = split_indent(line);
    if is_non_list_rest(rest) {
        return false;
    }
    if is_list_keyword {
        return true;
    }
    match parse_raw_marker(rest) {
        Some(RawMarker {
            kind: RawMarkerKind::Checkbox { .. },
            ..
        }) => settings.auto_checkboxes,
        Some(RawMarker {
            kind: RawMarkerKind::Bullet,
            ..
        }) => settings.auto_bullets,
        Some(RawMarker {
            kind: RawMarkerKind::Numbered { .. },
            ..
        }) => settings.auto_numbered_lists,
        None => false,
    }
}

pub fn toggle_check_line(
    content: &str,
    line_index: usize,
    is_list_keyword: bool,
    settings: &Settings,
) -> String {
    toggle_check_lines(content, line_index, line_index, is_list_keyword, settings)
}

pub fn toggle_check_lines(
    content: &str,
    start_line: usize,
    end_line: usize,
    is_list_keyword: bool,
    settings: &Settings,
) -> String {
    let mut lines: Vec<String> = split_lines(content).into_iter().map(str::to_string).collect();
    if lines.is_empty() {
        return content.to_string();
    }
    let (lo, hi) = if start_line <= end_line {
        (start_line, end_line)
    } else {
        (end_line, start_line)
    };
    if lo >= lines.len() {
        return content.to_string();
    }
    let hi = hi.min(lines.len() - 1);
    let fences = find_code_fence_blocks_detailed(content);

    // Collect eligible lines in lo..=hi and their current checked state.
    let mut eligible: Vec<(usize, bool)> = Vec::new();
    for (idx, line) in lines.iter().enumerate().take(hi + 1).skip(lo) {
        if (is_list_keyword && idx == 0) || is_line_in_code_fence(&fences, idx) {
            continue;
        }
        let (_lvl, _indent, rest) = split_indent(line);
        if is_non_list_rest(rest) {
            continue;
        }
        if let Some(raw) = parse_raw_marker(rest) {
            if let RawMarkerKind::Checkbox { checked, .. } = raw.kind {
                eligible.push((idx, checked));
            }
        } else if is_list_keyword {
            eligible.push((idx, false));
        }
    }

    if eligible.is_empty() {
        return content.to_string();
    }

    let target_checked = !eligible.iter().all(|&(_, checked)| checked);
    let mut newly_checked = vec![false; lines.len()];
    let mut any_newly_checked = false;

    for (idx, was_checked) in eligible {
        if was_checked == target_checked {
            continue;
        }
        let (indent, rest) = {
            let (_lvl, indent, rest) = split_indent(&lines[idx]);
            (indent.to_string(), rest.to_string())
        };
        if let Some(raw) = parse_raw_marker(&rest) {
            if let RawMarkerKind::Checkbox { dashed, .. } = raw.kind {
                let new_prefix = match (dashed, target_checked) {
                    (true, true) => "- [x] ",
                    (true, false) => "- [ ] ",
                    (false, true) => "[x] ",
                    (false, false) => "[] ",
                };
                lines[idx] = format!("{indent}{new_prefix}{}", raw.text);
                if target_checked {
                    newly_checked[idx] = true;
                    any_newly_checked = true;
                }
            }
        } else if is_list_keyword && target_checked {
            lines[idx] = format!("{indent}[x] {rest}");
            newly_checked[idx] = true;
            any_newly_checked = true;
        }
    }

    if any_newly_checked {
        match settings.checked_item_action {
            CheckedItemAction::StayInPlace => {}
            CheckedItemAction::Delete => {
                for idx in (0..lines.len()).rev() {
                    if newly_checked[idx] {
                        lines.remove(idx);
                    }
                }
            }
            CheckedItemAction::MoveToBottom => {
                let mut i = 0;
                while i < lines.len() {
                    if !newly_checked[i] {
                        i += 1;
                        continue;
                    }
                    let mut group_end = i;
                    while group_end + 1 < lines.len()
                        && is_list_group_member(
                            &lines[group_end + 1],
                            group_end + 1,
                            is_list_keyword,
                            &fences,
                            settings,
                        )
                    {
                        group_end += 1;
                    }
                    if group_end > i {
                        let mut stayed = Vec::with_capacity(group_end - i + 1);
                        let mut moved = Vec::new();
                        for idx in i..=group_end {
                            if newly_checked[idx] {
                                moved.push(lines[idx].clone());
                            } else {
                                stayed.push(lines[idx].clone());
                            }
                        }
                        stayed.extend(moved);
                        for (offset, item) in stayed.into_iter().enumerate() {
                            lines[i + offset] = item;
                        }
                    }
                    i = group_end + 1;
                }
            }
        }
    }

    lines.join("\n")
}

pub fn apply_check_trigger_if_typed(
    content: &str,
    line_index: usize,
    is_list_keyword: bool,
    settings: &Settings,
) -> Option<String> {
    if !is_list_keyword || settings.list_check_trigger.is_empty() || line_index == 0 {
        return None;
    }
    let mut lines: Vec<String> = split_lines(content).into_iter().map(str::to_string).collect();
    if line_index >= lines.len() {
        return None;
    }
    let fences = find_code_fence_blocks_detailed(content);
    if is_line_in_code_fence(&fences, line_index) {
        return None;
    }
    let trigger = settings.list_check_trigger.as_str();
    let line = &lines[line_index];
    let (_lvl, _indent, rest) = split_indent(line);
    if is_non_list_rest(rest) {
        return None;
    }

    let stripped = line.strip_suffix(trigger)?;
    let cleaned = stripped.trim_end_matches([' ', '\t']);
    if cleaned.trim().is_empty() {
        return None;
    }

    lines[line_index] = cleaned.to_string();
    let intermediate = lines.join("\n");
    Some(toggle_check_line(
        &intermediate,
        line_index,
        is_list_keyword,
        settings,
    ))
}

pub fn handle_enter_in_list(
    content: &str,
    line_index: usize,
    is_list_keyword: bool,
    settings: &Settings,
) -> Option<String> {
    let mut lines: Vec<String> = split_lines(content).into_iter().map(str::to_string).collect();
    if line_index >= lines.len() {
        return None;
    }
    if is_list_keyword && line_index == 0 {
        return None;
    }

    let fences = find_code_fence_blocks_detailed(content);
    if is_line_in_code_fence(&fences, line_index) {
        return None;
    }

    let (indent, rest) = {
        let (_lvl, indent, rest) = split_indent(&lines[line_index]);
        (indent.to_string(), rest.to_string())
    };
    if is_non_list_rest(&rest) {
        return None;
    }

    let raw = parse_raw_marker(&rest)?;
    let active = match raw.kind {
        RawMarkerKind::Checkbox { .. } => settings.auto_checkboxes || is_list_keyword,
        RawMarkerKind::Bullet => settings.auto_bullets || is_list_keyword,
        RawMarkerKind::Numbered { .. } => settings.auto_numbered_lists || is_list_keyword,
    };
    if !active {
        return None;
    }

    let is_numbered = matches!(raw.kind, RawMarkerKind::Numbered { .. });

    if raw.text.trim().is_empty() {
        if !indent.is_empty() {
            let outdented_indent = indent
                .strip_prefix('\t')
                .or_else(|| indent.strip_prefix("  "))
                .or_else(|| indent.strip_prefix(' '))
                .unwrap_or("");
            lines[line_index] = format!("{outdented_indent}{}", raw.prefix);
        } else {
            lines[line_index] = String::new();
        }
        let joined = lines.join("\n");
        return Some(if is_numbered {
            renumber_lists(&joined)
        } else {
            joined
        });
    }

    let next_line = match raw.kind {
        RawMarkerKind::Checkbox { dashed, .. } => {
            if dashed {
                format!("{indent}- [ ] ")
            } else if raw.prefix.starts_with("[ ]") {
                format!("{indent}[ ] ")
            } else {
                format!("{indent}[] ")
            }
        }
        RawMarkerKind::Bullet => format!("{indent}{}", raw.prefix),
        RawMarkerKind::Numbered { number } => format!("{indent}{}. ", number + 1),
    };

    lines.insert(line_index + 1, next_line);
    let joined = lines.join("\n");
    Some(if is_numbered {
        renumber_lists(&joined)
    } else {
        joined
    })
}

pub fn renumber_lists(content: &str) -> String {
    if content.is_empty() {
        return String::new();
    }
    let lines = split_lines(content);
    let fences = find_code_fence_blocks_detailed(content);
    let mut out = Vec::with_capacity(lines.len());
    let mut stack: Vec<(usize, usize)> = Vec::new();

    for (line_index, line) in lines.into_iter().enumerate() {
        if is_line_in_code_fence(&fences, line_index) {
            stack.clear();
            out.push(line.to_string());
            continue;
        }
        let (indent_level, indent, rest) = split_indent(line);
        if is_non_list_rest(rest) {
            stack.clear();
            out.push(line.to_string());
            continue;
        }

        if let Some(RawMarker {
            kind: RawMarkerKind::Numbered { number },
            text,
            ..
        }) = parse_raw_marker(rest)
        {
            while stack.last().is_some_and(|&(lvl, _)| lvl > indent_level) {
                stack.pop();
            }
            let assigned = if let Some(top) = stack.last_mut().filter(|(lvl, _)| *lvl == indent_level)
            {
                let n = top.1;
                top.1 += 1;
                n
            } else {
                let start = if !stack.is_empty() { 1 } else { number };
                stack.push((indent_level, start + 1));
                start
            };
            out.push(format!("{indent}{assigned}. {text}"));
        } else {
            while stack.last().is_some_and(|&(lvl, _)| lvl >= indent_level) {
                stack.pop();
            }
            out.push(line.to_string());
        }
    }

    out.join("\n")
}

pub fn indent_line(content: &str, line_index: usize) -> String {
    indent_lines(content, line_index, line_index)
}

pub fn indent_lines(content: &str, start_line: usize, end_line: usize) -> String {
    let mut lines: Vec<String> = split_lines(content).into_iter().map(str::to_string).collect();
    if lines.is_empty() {
        return content.to_string();
    }
    let (lo, hi) = if start_line <= end_line {
        (start_line, end_line)
    } else {
        (end_line, start_line)
    };
    if lo >= lines.len() {
        return content.to_string();
    }
    let hi = hi.min(lines.len() - 1);
    let multi = lo < hi;
    let has_non_empty = lines[lo..=hi].iter().any(|l| !l.trim().is_empty());

    for line in &mut lines[lo..=hi] {
        if multi && has_non_empty && line.trim().is_empty() {
            continue;
        }
        line.insert_str(0, "  ");
    }
    lines.join("\n")
}

pub fn outdent_line(content: &str, line_index: usize) -> String {
    outdent_lines(content, line_index, line_index)
}

pub fn outdent_lines(content: &str, start_line: usize, end_line: usize) -> String {
    let mut lines: Vec<String> = split_lines(content).into_iter().map(str::to_string).collect();
    if lines.is_empty() {
        return content.to_string();
    }
    let (lo, hi) = if start_line <= end_line {
        (start_line, end_line)
    } else {
        (end_line, start_line)
    };
    if lo >= lines.len() {
        return content.to_string();
    }
    let hi = hi.min(lines.len() - 1);

    for line in &mut lines[lo..=hi] {
        if let Some(stripped) = line.strip_prefix('\t') {
            *line = stripped.to_string();
        } else if let Some(stripped) = line.strip_prefix("  ") {
            *line = stripped.to_string();
        } else if let Some(stripped) = line.strip_prefix(' ') {
            *line = stripped.to_string();
        }
    }
    lines.join("\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CycleTarget {
    Checkbox,
    Bullet,
    Numbered,
}

pub fn cycle_list_marker(content: &str, start_line: usize, end_line: usize) -> String {
    let mut lines: Vec<String> = split_lines(content).into_iter().map(str::to_string).collect();
    if lines.is_empty() {
        return content.to_string();
    }
    let (lo, hi) = if start_line <= end_line {
        (start_line, end_line)
    } else {
        (end_line, start_line)
    };
    if lo >= lines.len() {
        return content.to_string();
    }
    let hi = hi.min(lines.len() - 1);

    let first_kind = lines[lo..=hi].iter().find_map(|line| {
        let (_lvl, _indent, rest) = split_indent(line);
        if rest.trim().is_empty() {
            return None;
        }
        Some(parse_raw_marker(rest).map(|m| m.kind))
    });

    let target = match first_kind {
        None => return content.to_string(),
        Some(None) => CycleTarget::Checkbox,
        Some(Some(RawMarkerKind::Checkbox { .. })) => CycleTarget::Bullet,
        Some(Some(RawMarkerKind::Bullet)) => CycleTarget::Numbered,
        Some(Some(RawMarkerKind::Numbered { .. })) => CycleTarget::Checkbox,
    };

    let mut next_num = 1usize;
    for line in &mut lines[lo..=hi] {
        let (_lvl, indent, rest) = split_indent(line);
        if rest.trim().is_empty() {
            continue;
        }
        let indent_owned = indent.to_string();
        let body = match parse_raw_marker(rest) {
            Some(m) => m.text.to_string(),
            None => rest.to_string(),
        };
        *line = match target {
            CycleTarget::Checkbox => format!("{indent_owned}[] {body}"),
            CycleTarget::Bullet => format!("{indent_owned}- {body}"),
            CycleTarget::Numbered => {
                let n = next_num;
                next_num += 1;
                format!("{indent_owned}{n}. {body}")
            }
        };
    }

    let joined = lines.join("\n");
    if target == CycleTarget::Numbered {
        renumber_lists(&joined)
    } else {
        joined
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_inline_markers_and_respects_settings_and_code_mode() {
        let settings = Settings::default();
        let content = "[] todo\n[x] done\n- [ ] dash todo\n- [x] dash done\n- bullet\n3. third";
        let parsed = parse_list_lines(content, false, false, &settings);
        assert_eq!(parsed.len(), 6);
        assert_eq!(parsed[0].marker, Some(LineMarkerKind::Checkbox { checked: false }));
        assert_eq!(parsed[0].text, "todo");
        assert_eq!(parsed[1].marker, Some(LineMarkerKind::Checkbox { checked: true }));
        assert_eq!(parsed[2].marker, Some(LineMarkerKind::Checkbox { checked: false }));
        assert_eq!(parsed[3].marker, Some(LineMarkerKind::Checkbox { checked: true }));
        assert_eq!(parsed[4].marker, Some(LineMarkerKind::Bullet));
        assert_eq!(
            parsed[5].marker,
            Some(LineMarkerKind::Numbered {
                number: 3,
                display_label: "3.".into(),
            })
        );

        let code_parsed = parse_list_lines(content, false, true, &settings);
        assert!(code_parsed.iter().all(|l| l.marker.is_none()));

        let disabled = Settings {
            auto_checkboxes: false,
            auto_bullets: false,
            auto_numbered_lists: false,
            ..Settings::default()
        };
        let disabled_parsed = parse_list_lines(content, false, false, &disabled);
        assert!(disabled_parsed.iter().all(|l| l.marker.is_none()));
    }

    #[test]
    fn parses_list_keyword_mode_with_header_comments_and_headings() {
        let settings = Settings::default();
        let content = "list: Groceries\n# Dairy\n// note\nMilk\n[x] Cheese\n\nBread";
        let parsed = parse_list_lines(content, true, false, &settings);
        assert_eq!(parsed[0].marker, None);
        assert!(parsed[1].is_heading);
        assert_eq!(parsed[1].marker, None);
        assert!(parsed[2].is_comment);
        assert_eq!(parsed[2].marker, None);
        assert_eq!(parsed[3].marker, Some(LineMarkerKind::Checkbox { checked: false }));
        assert_eq!(parsed[3].text, "Milk");
        assert_eq!(parsed[4].marker, Some(LineMarkerKind::Checkbox { checked: true }));
        assert_eq!(parsed[4].text, "Cheese");
        assert_eq!(parsed[5].marker, None);
        assert_eq!(parsed[6].marker, Some(LineMarkerKind::Checkbox { checked: false }));
    }

    #[test]
    fn nested_numbered_lists_compute_alpha_and_roman_labels() {
        let settings = Settings::default();
        let content = "1. Top\n  1. Sub A\n  2. Sub B\n    1. Sub i\n    4. Sub iv\n\t\t5. Sub v";
        let parsed = parse_list_lines(content, false, false, &settings);
        assert_eq!(
            parsed[0].marker,
            Some(LineMarkerKind::Numbered { number: 1, display_label: "1.".into() })
        );
        assert_eq!(parsed[1].indent_level, 1);
        assert_eq!(
            parsed[1].marker,
            Some(LineMarkerKind::Numbered { number: 1, display_label: "a.".into() })
        );
        assert_eq!(
            parsed[2].marker,
            Some(LineMarkerKind::Numbered { number: 2, display_label: "b.".into() })
        );
        assert_eq!(parsed[3].indent_level, 2);
        assert_eq!(
            parsed[3].marker,
            Some(LineMarkerKind::Numbered { number: 1, display_label: "i.".into() })
        );
        assert_eq!(
            parsed[4].marker,
            Some(LineMarkerKind::Numbered { number: 4, display_label: "iv.".into() })
        );
        assert_eq!(
            parsed[5].marker,
            Some(LineMarkerKind::Numbered { number: 5, display_label: "v.".into() })
        );
    }

    #[test]
    fn toggle_check_respects_stay_move_and_delete_actions() {
        let mut settings = Settings::default();
        let content = "[] a\n[] b\n[] c\n\n[] other";

        settings.checked_item_action = CheckedItemAction::StayInPlace;
        assert_eq!(
            toggle_check_line(content, 0, false, &settings),
            "[x] a\n[] b\n[] c\n\n[] other"
        );

        settings.checked_item_action = CheckedItemAction::MoveToBottom;
        assert_eq!(
            toggle_check_line(content, 0, false, &settings),
            "[] b\n[] c\n[x] a\n\n[] other"
        );

        settings.checked_item_action = CheckedItemAction::Delete;
        assert_eq!(
            toggle_check_line(content, 0, false, &settings),
            "[] b\n[] c\n\n[] other"
        );
    }

    #[test]
    fn check_trigger_strips_and_checks_in_list_mode() {
        let settings = Settings {
            checked_item_action: CheckedItemAction::MoveToBottom,
            ..Settings::default()
        };
        let content = "list\nBuy milk /x\nWalk dog";
        let updated = apply_check_trigger_if_typed(content, 1, true, &settings).unwrap();
        assert_eq!(updated, "list\nWalk dog\n[x] Buy milk");

        assert_eq!(apply_check_trigger_if_typed(content, 1, false, &settings), None);
    }

    #[test]
    fn enter_in_list_continues_ends_and_renumbers() {
        let settings = Settings::default();
        let after_bullet = handle_enter_in_list("- one\n- two", 0, false, &settings).unwrap();
        assert_eq!(after_bullet, "- one\n- \n- two");

        let ended = handle_enter_in_list("- one\n- ", 1, false, &settings).unwrap();
        assert_eq!(ended, "- one\n");

        let numbered = handle_enter_in_list("4. a\n5. b", 0, false, &settings).unwrap();
        assert_eq!(numbered, "4. a\n5. \n6. b");
    }

    #[test]
    fn renumber_indent_outdent_and_cycle_marker() {
        assert_eq!(renumber_lists("4. a\n9. b\n2. c"), "4. a\n5. b\n6. c");
        assert_eq!(indent_line("a\nb", 1), "a\n  b");
        assert_eq!(outdent_line("a\n  b", 1), "a\nb");
        assert_eq!(outdent_line("\tb", 0), "b");

        let s1 = cycle_list_marker("alpha\nbeta", 0, 1);
        assert_eq!(s1, "[] alpha\n[] beta");
        let s2 = cycle_list_marker(&s1, 0, 1);
        assert_eq!(s2, "- alpha\n- beta");
        let s3 = cycle_list_marker(&s2, 0, 1);
        assert_eq!(s3, "1. alpha\n2. beta");
        let s4 = cycle_list_marker(&s3, 0, 1);
        assert_eq!(s4, "[] alpha\n[] beta");
    }

    #[test]
    fn ignores_list_markers_inside_fenced_code_blocks() {
        let settings = Settings::default();
        let content = concat!(
            "- outside\n",
            "```markdown\n",
            "- inside bullet\n",
            "[] inside checkbox\n",
            "5. inside numbered\n",
            "```\n",
            "~~~yaml\n",
            "- inside tilde\n",
            "~~~\n",
            "1. after"
        );
        let parsed = parse_list_lines(content, false, false, &settings);
        assert_eq!(parsed[0].marker, Some(LineMarkerKind::Bullet));
        for line in &parsed[1..=8] {
            assert_eq!(
                line.marker, None,
                "expected no marker inside code fence at line {}",
                line.line_index
            );
        }
        assert_eq!(
            parsed[9].marker,
            Some(LineMarkerKind::Numbered {
                number: 1,
                display_label: "1.".into()
            })
        );

        // renumber_lists, toggle_check_line, and handle_enter_in_list ignore fenced code
        assert_eq!(renumber_lists(content), content);
        assert_eq!(toggle_check_line(content, 3, false, &settings), content);
        assert_eq!(handle_enter_in_list(content, 2, false, &settings), None);
    }

    #[test]
    fn supports_star_and_plus_bullets_and_preserves_marker_on_enter() {
        let settings = Settings::default();
        let content = "* star item\n+ plus item\n- dash item";
        let parsed = parse_list_lines(content, false, false, &settings);
        assert_eq!(parsed[0].marker, Some(LineMarkerKind::Bullet));
        assert_eq!(parsed[0].text, "star item");
        assert_eq!(parsed[1].marker, Some(LineMarkerKind::Bullet));
        assert_eq!(parsed[1].text, "plus item");
        assert_eq!(parsed[2].marker, Some(LineMarkerKind::Bullet));
        assert_eq!(parsed[2].text, "dash item");

        assert_eq!(
            handle_enter_in_list("* star item", 0, false, &settings).as_deref(),
            Some("* star item\n* ")
        );
        assert_eq!(
            handle_enter_in_list("+ plus item", 0, false, &settings).as_deref(),
            Some("+ plus item\n+ ")
        );
        assert_eq!(cycle_list_marker("* star item", 0, 0), "1. star item");
        assert_eq!(cycle_list_marker("[] item", 0, 0), "- item");
    }

    #[test]
    fn skips_headings_h1_to_h6_blockquotes_and_horizontal_rules_in_list_mode() {
        let settings = Settings::default();
        let content = "list: Notes\n#### H4\n###### H6\n> quote\n---\n***\nActual item";
        let parsed = parse_list_lines(content, true, false, &settings);
        assert_eq!(parsed[0].marker, None);
        assert!(parsed[1].is_heading);
        assert_eq!(parsed[1].marker, None);
        assert!(parsed[2].is_heading);
        assert_eq!(parsed[2].marker, None);
        assert_eq!(parsed[3].marker, None);
        assert_eq!(parsed[4].marker, None);
        assert_eq!(parsed[5].marker, None);
        assert_eq!(
            parsed[6].marker,
            Some(LineMarkerKind::Checkbox { checked: false })
        );
        assert_eq!(parsed[6].text, "Actual item");

        // MoveToBottom stops before quote/hr/heading
        let mut move_settings = Settings::default();
        move_settings.checked_item_action = CheckedItemAction::MoveToBottom;
        let list_with_sep = "list: Notes\nItem 1\nItem 2\n---\nItem 3";
        assert_eq!(
            toggle_check_line(list_with_sep, 1, true, &move_settings),
            "list: Notes\nItem 2\n[x] Item 1\n---\nItem 3"
        );
    }

    #[test]
    fn multiline_indent_outdent_and_toggle_check_lines() {
        assert_eq!(indent_lines("a\nb\nc", 0, 1), "  a\n  b\nc");
        assert_eq!(indent_lines("a\n\nb", 0, 2), "  a\n\n  b");
        assert_eq!(outdent_lines("  a\n\tb\n c\nd", 0, 2), "a\nb\nc\nd");
        assert_eq!(outdent_lines("  a\n  b", 1, 0), "a\nb");

        let mut settings = Settings::default();
        settings.checked_item_action = CheckedItemAction::StayInPlace;
        assert_eq!(
            toggle_check_lines("[] a\n[] b\n[] c", 0, 1, false, &settings),
            "[x] a\n[x] b\n[] c"
        );
        assert_eq!(
            toggle_check_lines("[x] a\n[x] b\n[] c", 0, 1, false, &settings),
            "[] a\n[] b\n[] c"
        );

        settings.checked_item_action = CheckedItemAction::MoveToBottom;
        assert_eq!(
            toggle_check_lines("[] a\n[] b\n[] c", 0, 1, false, &settings),
            "[] c\n[x] a\n[x] b"
        );
    }

    #[test]
    fn enter_on_empty_nested_list_outdents_one_level_and_renumbers() {
        let settings = Settings::default();
        assert_eq!(
            handle_enter_in_list("- parent\n  - ", 1, false, &settings).as_deref(),
            Some("- parent\n- ")
        );
        assert_eq!(
            handle_enter_in_list("- parent\n    - ", 1, false, &settings).as_deref(),
            Some("- parent\n  - ")
        );
        assert_eq!(
            handle_enter_in_list("- [ ] parent\n  - [ ] ", 1, false, &settings).as_deref(),
            Some("- [ ] parent\n- [ ] ")
        );
        assert_eq!(
            handle_enter_in_list("1. parent\n  1. \n2. next", 1, false, &settings).as_deref(),
            Some("1. parent\n2. \n3. next")
        );
        assert_eq!(
            handle_enter_in_list("- a\n- \nNext", 1, false, &settings).as_deref(),
            Some("- a\n\nNext")
        );
    }

    #[test]
    fn renumber_lists_resets_nested_sublist_start_to_one() {
        assert_eq!(
            renumber_lists("1. A\n  2. B\n3. C"),
            "1. A\n  1. B\n2. C"
        );
        assert_eq!(
            renumber_lists("1. A\n1. B\n2. C"),
            "1. A\n2. B\n3. C"
        );
        assert_eq!(
            renumber_lists("1. A\n  3. B\n  9. C\n2. D\n  4. E"),
            "1. A\n  1. B\n  2. C\n2. D\n  1. E"
        );
    }
}
