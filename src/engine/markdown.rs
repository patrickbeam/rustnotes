use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Normal,
    Heading(u8),
    Comment,
    CodeFence,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub inline_code: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyledSpan {
    pub range: Range<usize>,
    pub text: String,
    pub style: InlineStyle,
}

pub fn classify_line(line: &str) -> LineKind {
    let trimmed = line.trim_start();
    if trimmed.starts_with("```") {
        LineKind::CodeFence
    } else if trimmed.starts_with("//") {
        LineKind::Comment
    } else if trimmed.starts_with("### ") {
        LineKind::Heading(3)
    } else if trimmed.starts_with("## ") {
        LineKind::Heading(2)
    } else if trimmed.starts_with("# ") {
        LineKind::Heading(1)
    } else {
        LineKind::Normal
    }
}

fn find_closing_delim(s: &str, delim: &str) -> Option<usize> {
    if delim.len() > 1 {
        let mut pos = 0;
        while let Some(rel) = s[pos..].find(delim) {
            let idx = pos + rel;
            if idx > 0 {
                return Some(idx);
            }
            pos = idx + delim.len();
        }
        return None;
    }

    let ch = delim.as_bytes()[0];
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == ch {
            let prev_same = i > 0 && bytes[i - 1] == ch;
            let next_same = i + 1 < bytes.len() && bytes[i + 1] == ch;
            if i > 0 && !prev_same && !next_same {
                if ch == b'_' {
                    let next_alnum = s[i + 1..]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphanumeric);
                    if next_alnum {
                        i += 1;
                        continue;
                    }
                }
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn push_span(out: &mut Vec<StyledSpan>, range: Range<usize>, text: &str, style: InlineStyle) {
    if range.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.style == style && last.range.end == range.start {
            last.range.end = range.end;
            last.text.push_str(text);
            return;
        }
    }
    out.push(StyledSpan {
        range,
        text: text.to_string(),
        style,
    });
}

fn parse_inline_rec(
    slice: &str,
    base_offset: usize,
    style: InlineStyle,
    out: &mut Vec<StyledSpan>,
) {
    let mut i = 0;
    let mut plain_start = 0;

    while i < slice.len() {
        let rem = &slice[i..];

        if let Some(after) = rem.strip_prefix('`') {
            if let Some(close_rel) = after.find('`') {
                if close_rel > 0 {
                    push_span(
                        out,
                        (base_offset + plain_start)..(base_offset + i),
                        &slice[plain_start..i],
                        style,
                    );
                    let inner_start = i + 1;
                    let inner_end = inner_start + close_rel;
                    let mut code_style = style;
                    code_style.inline_code = true;
                    push_span(
                        out,
                        (base_offset + inner_start)..(base_offset + inner_end),
                        &slice[inner_start..inner_end],
                        code_style,
                    );
                    i = inner_end + 1;
                    plain_start = i;
                    continue;
                }
            }
        }

        if let Some(after) = rem.strip_prefix("***") {
            if let Some(close_rel) = find_closing_delim(after, "***") {
                push_span(
                    out,
                    (base_offset + plain_start)..(base_offset + i),
                    &slice[plain_start..i],
                    style,
                );
                let inner_start = i + 3;
                let inner_end = inner_start + close_rel;
                let mut next_style = style;
                next_style.bold = true;
                next_style.italic = true;
                parse_inline_rec(
                    &slice[inner_start..inner_end],
                    base_offset + inner_start,
                    next_style,
                    out,
                );
                i = inner_end + 3;
                plain_start = i;
                continue;
            }
        }

        if let Some(after) = rem.strip_prefix("**") {
            if let Some(close_rel) = find_closing_delim(after, "**") {
                push_span(
                    out,
                    (base_offset + plain_start)..(base_offset + i),
                    &slice[plain_start..i],
                    style,
                );
                let inner_start = i + 2;
                let inner_end = inner_start + close_rel;
                let mut next_style = style;
                next_style.bold = true;
                parse_inline_rec(
                    &slice[inner_start..inner_end],
                    base_offset + inner_start,
                    next_style,
                    out,
                );
                i = inner_end + 2;
                plain_start = i;
                continue;
            }
        }

        if let Some(after) = rem.strip_prefix("__") {
            if let Some(close_rel) = find_closing_delim(after, "__") {
                push_span(
                    out,
                    (base_offset + plain_start)..(base_offset + i),
                    &slice[plain_start..i],
                    style,
                );
                let inner_start = i + 2;
                let inner_end = inner_start + close_rel;
                let mut next_style = style;
                next_style.underline = true;
                parse_inline_rec(
                    &slice[inner_start..inner_end],
                    base_offset + inner_start,
                    next_style,
                    out,
                );
                i = inner_end + 2;
                plain_start = i;
                continue;
            }
        }

        if let Some(after) = rem.strip_prefix("~~") {
            if let Some(close_rel) = find_closing_delim(after, "~~") {
                push_span(
                    out,
                    (base_offset + plain_start)..(base_offset + i),
                    &slice[plain_start..i],
                    style,
                );
                let inner_start = i + 2;
                let inner_end = inner_start + close_rel;
                let mut next_style = style;
                next_style.strikethrough = true;
                parse_inline_rec(
                    &slice[inner_start..inner_end],
                    base_offset + inner_start,
                    next_style,
                    out,
                );
                i = inner_end + 2;
                plain_start = i;
                continue;
            }
        }

        if rem.starts_with('*') && !rem.starts_with("**") {
            if let Some(close_rel) = find_closing_delim(&rem[1..], "*") {
                push_span(
                    out,
                    (base_offset + plain_start)..(base_offset + i),
                    &slice[plain_start..i],
                    style,
                );
                let inner_start = i + 1;
                let inner_end = inner_start + close_rel;
                let mut next_style = style;
                next_style.italic = true;
                parse_inline_rec(
                    &slice[inner_start..inner_end],
                    base_offset + inner_start,
                    next_style,
                    out,
                );
                i = inner_end + 1;
                plain_start = i;
                continue;
            }
        }

        if rem.starts_with('_') && !rem.starts_with("__") {
            let prev_alnum = slice[..i]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
            if !prev_alnum {
                if let Some(close_rel) = find_closing_delim(&rem[1..], "_") {
                    push_span(
                        out,
                        (base_offset + plain_start)..(base_offset + i),
                        &slice[plain_start..i],
                        style,
                    );
                    let inner_start = i + 1;
                    let inner_end = inner_start + close_rel;
                    let mut next_style = style;
                    next_style.italic = true;
                    parse_inline_rec(
                        &slice[inner_start..inner_end],
                        base_offset + inner_start,
                        next_style,
                        out,
                    );
                    i = inner_end + 1;
                    plain_start = i;
                    continue;
                }
            }
        }

        let ch_len = rem.chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    push_span(
        out,
        (base_offset + plain_start)..(base_offset + slice.len()),
        &slice[plain_start..],
        style,
    );
}

pub fn parse_inline_markdown(line: &str) -> Vec<StyledSpan> {
    if line.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    parse_inline_rec(line, 0, InlineStyle::default(), &mut out);
    out
}

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_wrapped_outside(content: &str, start: usize, end: usize, marker: &str) -> bool {
    let before = &content[..start];
    let after = &content[end..];
    if !before.ends_with(marker) || !after.starts_with(marker) {
        return false;
    }
    if marker == "*" {
        let left_stars = before.bytes().rev().take_while(|&b| b == b'*').count();
        let right_stars = after.bytes().take_while(|&b| b == b'*').count();
        left_stars % 2 == 1 && right_stars % 2 == 1
    } else {
        true
    }
}

fn is_wrapped_inside(selected: &str, marker: &str) -> bool {
    if selected.len() < marker.len() * 2 || !selected.starts_with(marker) || !selected.ends_with(marker) {
        return false;
    }
    if marker == "*" {
        let left_stars = selected.bytes().take_while(|&b| b == b'*').count();
        let right_stars = selected.bytes().rev().take_while(|&b| b == b'*').count();
        left_stars % 2 == 1 && right_stars % 2 == 1
    } else {
        true
    }
}

pub fn toggle_wrap_markdown(
    content: &str,
    selection: (usize, usize),
    marker: &str,
) -> (String, (usize, usize)) {
    let a = clamp_char_boundary(content, selection.0);
    let b = clamp_char_boundary(content, selection.1);
    let (mut start, mut end) = if a <= b { (a, b) } else { (b, a) };

    if marker.is_empty() {
        return (content.to_string(), (start, end));
    }

    let mlen = marker.len();

    if start == end {
        let mut word_start = start;
        for (idx, ch) in content[..start].char_indices().rev() {
            if is_word_char(ch) {
                word_start = idx;
            } else {
                break;
            }
        }
        let mut word_end = end;
        for (rel, ch) in content[end..].char_indices() {
            if is_word_char(ch) {
                word_end = end + rel + ch.len_utf8();
            } else {
                break;
            }
        }

        if word_start == word_end {
            if is_wrapped_outside(content, start, end, marker) {
                let mut out = String::with_capacity(content.len() - 2 * mlen);
                out.push_str(&content[..start - mlen]);
                out.push_str(&content[end + mlen..]);
                let pos = start - mlen;
                return (out, (pos, pos));
            }
            let mut out = String::with_capacity(content.len() + 2 * mlen);
            out.push_str(&content[..start]);
            out.push_str(marker);
            out.push_str(marker);
            out.push_str(&content[start..]);
            let pos = start + mlen;
            return (out, (pos, pos));
        }
        start = word_start;
        end = word_end;
    }

    if is_wrapped_outside(content, start, end, marker) {
        let mut out = String::with_capacity(content.len() - 2 * mlen);
        out.push_str(&content[..start - mlen]);
        out.push_str(&content[start..end]);
        out.push_str(&content[end + mlen..]);
        return (out, (start - mlen, end - mlen));
    }

    let selected = &content[start..end];
    if is_wrapped_inside(selected, marker) {
        let mut out = String::with_capacity(content.len() - 2 * mlen);
        out.push_str(&content[..start]);
        out.push_str(&selected[mlen..selected.len() - mlen]);
        out.push_str(&content[end..]);
        return (out, (start, end - 2 * mlen));
    }

    let mut out = String::with_capacity(content.len() + 2 * mlen);
    out.push_str(&content[..start]);
    out.push_str(marker);
    out.push_str(selected);
    out.push_str(marker);
    out.push_str(&content[end..]);
    (out, (start + mlen, end + mlen))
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

pub fn cycle_heading_level(content: &str, line_index: usize) -> String {
    let mut lines: Vec<String> = split_lines(content).into_iter().map(str::to_string).collect();
    if line_index >= lines.len() {
        return content.to_string();
    }
    let line = &lines[line_index];
    lines[line_index] = if let Some(rest) = line.strip_prefix("### ") {
        rest.to_string()
    } else if let Some(rest) = line.strip_prefix("## ") {
        format!("### {rest}")
    } else if let Some(rest) = line.strip_prefix("# ") {
        format!("## {rest}")
    } else {
        format!("# {line}")
    };
    lines.join("\n")
}

pub fn toggle_comment_lines(content: &str, start_line: usize, end_line: usize) -> String {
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

    let has_non_empty = lines[lo..=hi].iter().any(|l| !l.trim().is_empty());
    let all_commented = lines[lo..=hi].iter().all(|l| {
        if has_non_empty && l.trim().is_empty() {
            true
        } else {
            l.trim_start().starts_with("//")
        }
    });

    for line in &mut lines[lo..=hi] {
        let indent_len = line.len() - line.trim_start().len();
        let indent = &line[..indent_len];
        let rest = &line[indent_len..];

        if all_commented {
            if let Some(after) = rest.strip_prefix("// ") {
                *line = format!("{indent}{after}");
            } else if let Some(after) = rest.strip_prefix("//") {
                *line = format!("{indent}{after}");
            }
        } else if (!has_non_empty || !rest.is_empty()) && !rest.starts_with("//") {
            *line = format!("{indent}// {rest}");
        }
    }

    lines.join("\n")
}

fn find_code_fence_blocks(lines: &[String]) -> Vec<(usize, usize)> {
    let mut blocks = Vec::new();
    let mut open: Option<usize> = None;
    for (idx, line) in lines.iter().enumerate() {
        if classify_line(line) == LineKind::CodeFence {
            if let Some(start) = open.take() {
                blocks.push((start, idx));
            } else {
                open = Some(idx);
            }
        }
    }
    if let Some(start) = open {
        blocks.push((start, lines.len() - 1));
    }
    blocks
}

fn fence_block_containing(blocks: &[(usize, usize)], line: usize) -> Option<(usize, usize)> {
    blocks
        .iter()
        .copied()
        .find(|&(start, end)| line >= start && line <= end)
}

pub fn move_lines(
    content: &str,
    start_line: usize,
    end_line: usize,
    up: bool,
) -> (String, usize, usize) {
    let lines: Vec<String> = split_lines(content).into_iter().map(str::to_string).collect();
    if lines.is_empty() {
        return (content.to_string(), start_line, end_line);
    }
    let (lo, hi) = if start_line <= end_line {
        (start_line, end_line)
    } else {
        (end_line, start_line)
    };
    if lo >= lines.len() {
        return (content.to_string(), start_line, end_line);
    }
    let mut sel_start = lo;
    let mut sel_end = hi.min(lines.len() - 1);

    let blocks = find_code_fence_blocks(&lines);
    for &(b_start, b_end) in &blocks {
        if sel_start <= b_end && sel_end >= b_start {
            sel_start = sel_start.min(b_start);
            sel_end = sel_end.max(b_end);
        }
    }

    if up {
        if sel_start == 0 {
            return (content.to_string(), sel_start, sel_end);
        }
        let neighbor = sel_start - 1;
        let (nb_start, nb_end) =
            fence_block_containing(&blocks, neighbor).unwrap_or((neighbor, neighbor));
        let mut out = Vec::with_capacity(lines.len());
        out.extend_from_slice(&lines[..nb_start]);
        out.extend_from_slice(&lines[sel_start..=sel_end]);
        out.extend_from_slice(&lines[nb_start..=nb_end]);
        out.extend_from_slice(&lines[sel_end + 1..]);
        let new_start = nb_start;
        let new_end = nb_start + (sel_end - sel_start);
        (out.join("\n"), new_start, new_end)
    } else {
        if sel_end + 1 >= lines.len() {
            return (content.to_string(), sel_start, sel_end);
        }
        let neighbor = sel_end + 1;
        let (nb_start, nb_end) =
            fence_block_containing(&blocks, neighbor).unwrap_or((neighbor, neighbor));
        let mut out = Vec::with_capacity(lines.len());
        out.extend_from_slice(&lines[..sel_start]);
        out.extend_from_slice(&lines[nb_start..=nb_end]);
        out.extend_from_slice(&lines[sel_start..=sel_end]);
        out.extend_from_slice(&lines[nb_end + 1..]);
        let shift = nb_end - nb_start + 1;
        (out.join("\n"), sel_start + shift, sel_end + shift)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_lines_accurately() {
        assert_eq!(classify_line("plain text"), LineKind::Normal);
        assert_eq!(classify_line("# H1"), LineKind::Heading(1));
        assert_eq!(classify_line("## H2"), LineKind::Heading(2));
        assert_eq!(classify_line("### H3"), LineKind::Heading(3));
        assert_eq!(classify_line("  // comment"), LineKind::Comment);
        assert_eq!(classify_line("```rust"), LineKind::CodeFence);
    }

    #[test]
    fn parses_inline_styles_and_combinations() {
        let spans = parse_inline_markdown("a **bold** *it* ~~del~~ __und__ `code` ***both*** **_b2_**");
        let styled: Vec<(&str, InlineStyle)> =
            spans.iter().map(|s| (s.text.as_str(), s.style)).collect();

        assert!(styled.iter().any(|(t, s)| *t == "bold" && s.bold && !s.italic));
        assert!(styled.iter().any(|(t, s)| *t == "it" && s.italic && !s.bold));
        assert!(styled.iter().any(|(t, s)| *t == "del" && s.strikethrough));
        assert!(styled.iter().any(|(t, s)| *t == "und" && s.underline));
        assert!(styled.iter().any(|(t, s)| *t == "code" && s.inline_code));
        assert!(styled.iter().any(|(t, s)| *t == "both" && s.bold && s.italic));
        assert!(styled.iter().any(|(t, s)| *t == "b2" && s.bold && s.italic));

        let snake = parse_inline_markdown("snake_case_name");
        assert_eq!(snake.len(), 1);
        assert_eq!(snake[0].style, InlineStyle::default());
    }

    #[test]
    fn toggle_wrap_handles_selection_word_unwrap_and_utf8() {
        let (wrapped, sel) = toggle_wrap_markdown("hello café world", (6, 11), "**");
        assert_eq!(wrapped, "hello **café** world");
        assert_eq!(sel, (8, 13));

        let (unwrapped, sel2) = toggle_wrap_markdown(&wrapped, sel, "**");
        assert_eq!(unwrapped, "hello café world");
        assert_eq!(sel2, (6, 11));

        let (word_wrap, wsel) = toggle_wrap_markdown("hello café world", (8, 8), "*");
        assert_eq!(word_wrap, "hello *café* world");
        assert_eq!(wsel, (7, 12));
    }

    #[test]
    fn cycles_heading_levels_and_toggles_comments() {
        let h1 = cycle_heading_level("Title", 0);
        assert_eq!(h1, "# Title");
        let h2 = cycle_heading_level(&h1, 0);
        assert_eq!(h2, "## Title");
        let h3 = cycle_heading_level(&h2, 0);
        assert_eq!(h3, "### Title");
        assert_eq!(cycle_heading_level(&h3, 0), "Title");

        let commented = toggle_comment_lines("a\n  b", 0, 1);
        assert_eq!(commented, "// a\n  // b");
        assert_eq!(toggle_comment_lines(&commented, 0, 1), "a\n  b");
    }

    #[test]
    fn moves_normal_lines_and_code_fences_as_single_units() {
        let doc = "top\n```rust\nlet x = 1;\n```\nbottom";

        let (moved_up, s, e) = move_lines(doc, 2, 2, true);
        assert_eq!(moved_up, "```rust\nlet x = 1;\n```\ntop\nbottom");
        assert_eq!((s, e), (0, 2));

        let (moved_down, s2, e2) = move_lines(doc, 0, 0, false);
        assert_eq!(moved_down, "```rust\nlet x = 1;\n```\ntop\nbottom");
        assert_eq!((s2, e2), (3, 3));
    }
}
