use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Normal,
    Heading(u8),
    Comment,
    CodeFence,
    CodeBlockBody,
    BlockQuote,
    HorizontalRule,
    TableHeader,
    TableDelimiter,
    TableRow,
}

impl LineKind {
    pub fn is_table(self) -> bool {
        matches!(
            self,
            LineKind::TableHeader | LineKind::TableDelimiter | LineKind::TableRow
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableRowPipes {
    pub leading_pipe: Option<usize>,
    pub trailing_pipe: Option<usize>,
    pub cell_count: usize,
}

fn is_escaped_byte(bytes: &[u8], idx: usize) -> bool {
    let mut backslashes = 0usize;
    let mut k = idx;
    while k > 0 && bytes[k - 1] == b'\\' {
        backslashes += 1;
        k -= 1;
    }
    backslashes % 2 == 1
}

/// Inspect a clean (no `\r`/`\n`) line for GFM pipe-table structure.
/// Appends byte offsets (relative to line start) of unescaped internal column
/// separator `|` characters into `inner_pipes` (after clearing it).
pub(crate) fn parse_table_row_pipes_into(
    clean_line: &str,
    inner_pipes: &mut Vec<usize>,
) -> Option<TableRowPipes> {
    inner_pipes.clear();
    if !clean_line.contains('|') {
        return None;
    }
    let bytes = clean_line.as_bytes();
    let t_start = clean_line.len() - clean_line.trim_start().len();
    let trimmed = clean_line[t_start..].trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let t_end = t_start + trimmed.len();

    let leading_pipe = if bytes[t_start] == b'|' {
        Some(t_start)
    } else {
        None
    };
    let inner_start = leading_pipe.map_or(t_start, |p| p + 1);

    let trailing_pipe =
        if t_end > inner_start && bytes[t_end - 1] == b'|' && !is_escaped_byte(bytes, t_end - 1) {
            Some(t_end - 1)
        } else {
            None
        };
    let inner_end = trailing_pipe.unwrap_or(t_end);

    for i in inner_start..inner_end {
        if bytes[i] == b'|' && !is_escaped_byte(bytes, i) {
            inner_pipes.push(i);
        }
    }

    if leading_pipe.is_none() && trailing_pipe.is_none() && inner_pipes.is_empty() {
        return None;
    }
    // Reject degenerate single `|` or empty `||`
    if inner_pipes.is_empty() && inner_start >= inner_end {
        return None;
    }

    Some(TableRowPipes {
        leading_pipe,
        trailing_pipe,
        cell_count: inner_pipes.len() + 1,
    })
}

fn is_table_delimiter_cell(cell: &str) -> bool {
    let trimmed = cell.trim();
    if trimmed.is_empty() {
        return false;
    }
    let s = trimmed.strip_prefix(':').unwrap_or(trimmed);
    let s = s.strip_suffix(':').unwrap_or(s);
    !s.is_empty() && s.bytes().all(|b| b == b'-')
}

fn parse_table_delimiter_row(clean_line: &str, pipe_buf: &mut Vec<usize>) -> Option<usize> {
    let pipes = parse_table_row_pipes_into(clean_line, pipe_buf)?;
    let t_start = clean_line.len() - clean_line.trim_start().len();
    let trimmed = clean_line[t_start..].trim_end();
    let t_end = t_start + trimmed.len();
    let inner_start = pipes.leading_pipe.map_or(t_start, |p| p + 1);
    let inner_end = pipes.trailing_pipe.unwrap_or(t_end);

    let mut cell_start = inner_start;
    for &pipe_idx in pipe_buf.iter() {
        if !is_table_delimiter_cell(&clean_line[cell_start..pipe_idx]) {
            return None;
        }
        cell_start = pipe_idx + 1;
    }
    if !is_table_delimiter_cell(&clean_line[cell_start..inner_end]) {
        return None;
    }
    Some(pipes.cell_count)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeFenceBlock {
    pub start_line: usize,
    pub end_line: usize,
    pub closed: bool,
    pub fence_char: char,
    pub fence_len: usize,
    pub language: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub body_start_byte: usize,
    pub body_end_byte: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedLine {
    pub line_index: usize,
    pub range: Range<usize>,
    pub raw_end: usize,
    pub kind: LineKind,
    pub prefix_range: Option<Range<usize>>,
    pub body_start: usize,
    pub fence_idx: Option<usize>,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownLink {
    pub full_range: Range<usize>,
    pub label_range: Range<usize>,
    pub url: String,
    pub is_markdown_link: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownImage {
    pub line_index: usize,
    pub full_range: Range<usize>,
    pub alt: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConcealGroup {
    pub line_index: usize,
    pub reveal_range: Range<usize>,
    pub conceal_ranges: Vec<Range<usize>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineParseResult {
    pub spans: Vec<StyledSpan>,
    pub conceal_groups: Vec<ConcealGroup>,
    pub links: Vec<MarkdownLink>,
    pub images: Vec<MarkdownImage>,
    pub code_spans: Vec<(Range<usize>, Range<usize>)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedDocument {
    pub lines: Vec<ParsedLine>,
    pub fences: Vec<CodeFenceBlock>,
    pub inline_spans: Vec<StyledSpan>,
    pub conceal_groups: Vec<ConcealGroup>,
    pub links: Vec<MarkdownLink>,
    pub images: Vec<MarkdownImage>,
    pub inline_code_spans: Vec<(Range<usize>, Range<usize>)>,
}

fn parse_fence_opener(clean_line: &str) -> Option<(char, usize, String)> {
    let trimmed = clean_line.trim_start();
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let fence_len = trimmed.bytes().take_while(|&b| b == first as u8).count();
    if fence_len < 3 {
        return None;
    }
    let info = &trimmed[fence_len..];
    if first == '`' && info.contains('`') {
        return None;
    }
    let language = info.split_whitespace().next().unwrap_or("").to_string();
    Some((first, fence_len, language))
}

fn is_closing_fence(clean_line: &str, open_char: char, open_len: usize) -> bool {
    let trimmed = clean_line.trim_start();
    if !trimmed.starts_with(open_char) {
        return false;
    }
    let count = trimmed.bytes().take_while(|&b| b == open_char as u8).count();
    count >= open_len && trimmed[count..].trim().is_empty()
}

fn parse_heading_prefix(clean_line: &str) -> Option<(u8, usize)> {
    let indent = clean_line.len() - clean_line.trim_start().len();
    let trimmed = &clean_line[indent..];
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = &trimmed[hashes..];
    if after.is_empty() {
        Some((hashes as u8, indent + hashes))
    } else if after.starts_with(' ') || after.starts_with('\t') {
        Some((hashes as u8, indent + hashes + 1))
    } else {
        None
    }
}

pub(crate) fn blockquote_prefix_len(clean_line: &str) -> Option<usize> {
    let bytes = clean_line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'>' {
        return None;
    }
    let after_first = i + 1;
    if after_first < bytes.len()
        && bytes[after_first] != b' '
        && bytes[after_first] != b'\t'
        && bytes[after_first] != b'>'
    {
        return None;
    }
    while i < bytes.len() && bytes[i] == b'>' {
        i += 1;
        if i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
            i += 1;
        }
        let mut j = i;
        while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b'>' {
            let after_next = j + 1;
            if after_next == bytes.len()
                || bytes[after_next] == b' '
                || bytes[after_next] == b'\t'
                || bytes[after_next] == b'>'
            {
                i = j;
                continue;
            }
        }
        break;
    }
    Some(i)
}

fn horizontal_rule_range(clean_line: &str) -> Option<Range<usize>> {
    let indent = clean_line.len() - clean_line.trim_start().len();
    let trimmed = clean_line[indent..].trim_end();
    let first = trimmed.chars().next()?;
    if first != '-' && first != '*' && first != '_' {
        return None;
    }
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch == first {
            count += 1;
        } else if ch != ' ' && ch != '\t' {
            return None;
        }
    }
    if count >= 3 {
        Some(indent..(indent + trimmed.len()))
    } else {
        None
    }
}

pub(crate) fn classify_non_fence_line(
    clean_line: &str,
    line_start: usize,
    clean_end: usize,
) -> Option<(LineKind, Option<Range<usize>>, usize)> {
    if parse_fence_opener(clean_line).is_some() {
        return None;
    }
    let trimmed = clean_line.trim_start();
    let classified = if trimmed.starts_with("//") {
        (LineKind::Comment, None, line_start)
    } else if let Some((lvl, pref_len)) = parse_heading_prefix(clean_line) {
        let p_end = line_start + pref_len;
        (LineKind::Heading(lvl), Some(line_start..p_end), p_end)
    } else if let Some(pref_len) = blockquote_prefix_len(clean_line) {
        let p_end = line_start + pref_len;
        (LineKind::BlockQuote, Some(line_start..p_end), p_end)
    } else if let Some(hr_rel) = horizontal_rule_range(clean_line) {
        (
            LineKind::HorizontalRule,
            Some((line_start + hr_rel.start)..(line_start + hr_rel.end)),
            clean_end,
        )
    } else {
        (LineKind::Normal, None, line_start)
    };
    Some(classified)
}

pub fn classify_line(line: &str) -> LineKind {
    let clean = line.strip_suffix('\r').unwrap_or(line);
    let trimmed = clean.trim_start();
    if parse_fence_opener(clean).is_some() {
        LineKind::CodeFence
    } else if trimmed.starts_with("//") {
        LineKind::Comment
    } else if let Some((lvl, _)) = parse_heading_prefix(clean) {
        LineKind::Heading(lvl)
    } else if blockquote_prefix_len(clean).is_some() {
        LineKind::BlockQuote
    } else if horizontal_rule_range(clean).is_some() {
        LineKind::HorizontalRule
    } else {
        LineKind::Normal
    }
}

pub fn find_code_fence_blocks_detailed(content: &str) -> Vec<CodeFenceBlock> {
    if content.is_empty() {
        return Vec::new();
    }
    let mut blocks: Vec<CodeFenceBlock> = Vec::new();
    let mut open_idx: Option<usize> = None;
    let mut last_body_end: usize = 0;

    let mut offset = 0usize;
    let mut last_line_index = 0usize;
    let mut last_raw_end = 0usize;

    for (line_index, raw_line) in content.split('\n').enumerate() {
        let line_start = offset;
        let raw_end = line_start + raw_line.len();
        let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let clean_end = line_start + clean_line.len();

        last_line_index = line_index;
        last_raw_end = raw_end;

        if let Some(f_idx) = open_idx {
            let open_char = blocks[f_idx].fence_char;
            let open_len = blocks[f_idx].fence_len;
            if is_closing_fence(clean_line, open_char, open_len) {
                let b = &mut blocks[f_idx];
                b.end_line = line_index;
                b.end_byte = raw_end;
                b.closed = true;
                b.body_end_byte = last_body_end.max(b.body_start_byte);
                open_idx = None;
            } else {
                last_body_end = clean_end;
            }
        } else if let Some((fence_char, fence_len, language)) = parse_fence_opener(clean_line) {
            let body_start_byte = if raw_end < content.len() {
                raw_end + 1
            } else {
                content.len()
            };
            last_body_end = body_start_byte;
            blocks.push(CodeFenceBlock {
                start_line: line_index,
                end_line: line_index,
                closed: false,
                fence_char,
                fence_len,
                language,
                start_byte: line_start,
                end_byte: raw_end,
                body_start_byte,
                body_end_byte: body_start_byte,
            });
            open_idx = Some(blocks.len() - 1);
        }

        offset = raw_end + 1;
    }

    if let Some(f_idx) = open_idx {
        let b = &mut blocks[f_idx];
        b.end_line = last_line_index;
        b.end_byte = last_raw_end;
        b.body_end_byte = last_body_end.max(b.body_start_byte);
    }

    blocks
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StyleAttr {
    Bold,
    Italic,
    Underline,
    Strikethrough,
}

#[derive(Clone, Debug)]
struct OpenStyleFrame {
    attr: StyleAttr,
    local_range: Range<usize>,
    open_len: usize,
    close_len: usize,
}

#[derive(Clone, Debug)]
struct OpenLinkFrame {
    local_range: Range<usize>,
    url: String,
    is_inline: bool,
    max_child_end: usize,
}

fn needs_inline_markdown_parse(slice: &str) -> bool {
    let bytes = slice.as_bytes();
    let mut non_intraword_underscores = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'*' | b'~' | b'`' | b'[' | b'<' | b'\\' => return true,
            b'_' => {
                let prev_alnum = i > 0 && bytes[i - 1].is_ascii_alphanumeric();
                let next_alnum = i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphanumeric();
                if !(prev_alnum && next_alnum) {
                    non_intraword_underscores += 1;
                    if non_intraword_underscores >= 2 {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

pub fn parse_inline_slice(
    slice: &str,
    base_offset: usize,
    line_index: usize,
) -> InlineParseResult {
    let mut buf = String::new();
    parse_inline_slice_with_buf(slice, base_offset, line_index, &mut buf)
}

pub(crate) fn parse_inline_slice_with_buf(
    slice: &str,
    base_offset: usize,
    line_index: usize,
    buf: &mut String,
) -> InlineParseResult {
    let mut result = InlineParseResult::default();
    if slice.is_empty() {
        return result;
    }

    if !needs_inline_markdown_parse(slice) {
        result.spans.push(StyledSpan {
            range: base_offset..(base_offset + slice.len()),
            text: slice.to_string(),
            style: InlineStyle::default(),
        });
        return result;
    }

    const PREFIX: &str = ". ";
    const SUFFIX: &str = " .";
    let prefix_len = PREFIX.len();
    let slice_end_in_buf = prefix_len + slice.len();

    buf.clear();
    let needed = prefix_len + slice.len() + SUFFIX.len();
    if buf.capacity() < needed {
        buf.reserve(needed - buf.capacity());
    }
    buf.push_str(PREFIX);
    buf.push_str(slice);
    buf.push_str(SUFFIX);

    let clip_range = |r: Range<usize>| -> Option<Range<usize>> {
        let s = r.start.max(prefix_len).min(slice_end_in_buf);
        let e = r.end.max(prefix_len).min(slice_end_in_buf);
        if s < e {
            Some((s - prefix_len)..(e - prefix_len))
        } else {
            None
        }
    };

    let mut style_stack: Vec<OpenStyleFrame> = Vec::new();
    let mut link_stack: Vec<OpenLinkFrame> = Vec::new();
    let mut image_depth: usize = 0;
    let mut image_range: Option<Range<usize>> = None;
    let mut image_url: Option<String> = None;
    let mut image_alt = String::new();
    let mut last_emitted_local_end: usize = 0;

    let compute_style = |stack: &[OpenStyleFrame]| -> InlineStyle {
        let mut st = InlineStyle::default();
        for f in stack {
            match f.attr {
                StyleAttr::Bold => st.bold = true,
                StyleAttr::Italic => st.italic = true,
                StyleAttr::Underline => st.underline = true,
                StyleAttr::Strikethrough => st.strikethrough = true,
            }
        }
        st
    };

    let options = Options::ENABLE_STRIKETHROUGH;
    let parser = Parser::new_ext(buf.as_str(), options).into_offset_iter();

    for (event, raw_range) in parser {
        match event {
            Event::Start(Tag::Emphasis) => {
                if image_depth > 0 || link_stack.last().is_some_and(|l| !l.is_inline) {
                    continue;
                }
                if let Some(lr) = clip_range(raw_range) {
                    if let Some(link) = link_stack.last_mut() {
                        link.max_child_end = link.max_child_end.max(lr.end);
                    }
                    style_stack.push(OpenStyleFrame {
                        attr: StyleAttr::Italic,
                        local_range: lr,
                        open_len: 1,
                        close_len: 1,
                    });
                }
            }
            Event::End(TagEnd::Emphasis) => {
                if image_depth > 0 || link_stack.last().is_some_and(|l| !l.is_inline) {
                    continue;
                }
                if let Some(frame) = style_stack.pop() {
                    emit_style_conceal(
                        &mut result.conceal_groups,
                        line_index,
                        base_offset,
                        &frame,
                    );
                }
            }
            Event::Start(Tag::Strong) => {
                if image_depth > 0 || link_stack.last().is_some_and(|l| !l.is_inline) {
                    continue;
                }
                if let Some(lr) = clip_range(raw_range) {
                    if let Some(link) = link_stack.last_mut() {
                        link.max_child_end = link.max_child_end.max(lr.end);
                    }
                    let text = &slice[lr.start..lr.end];
                    let attr = if text.starts_with("__") && text.ends_with("__") && text.len() >= 4
                    {
                        StyleAttr::Underline
                    } else {
                        StyleAttr::Bold
                    };
                    style_stack.push(OpenStyleFrame {
                        attr,
                        local_range: lr,
                        open_len: 2,
                        close_len: 2,
                    });
                }
            }
            Event::End(TagEnd::Strong) => {
                if image_depth > 0 || link_stack.last().is_some_and(|l| !l.is_inline) {
                    continue;
                }
                if let Some(frame) = style_stack.pop() {
                    emit_style_conceal(
                        &mut result.conceal_groups,
                        line_index,
                        base_offset,
                        &frame,
                    );
                }
            }
            Event::Start(Tag::Strikethrough) => {
                if image_depth > 0 || link_stack.last().is_some_and(|l| !l.is_inline) {
                    continue;
                }
                if let Some(lr) = clip_range(raw_range) {
                    if let Some(link) = link_stack.last_mut() {
                        link.max_child_end = link.max_child_end.max(lr.end);
                    }
                    let text = &slice[lr.start..lr.end];
                    let delim_len =
                        if text.starts_with("~~") && text.ends_with("~~") && text.len() >= 4 {
                            2
                        } else {
                            1
                        };
                    style_stack.push(OpenStyleFrame {
                        attr: StyleAttr::Strikethrough,
                        local_range: lr,
                        open_len: delim_len,
                        close_len: delim_len,
                    });
                }
            }
            Event::End(TagEnd::Strikethrough) => {
                if image_depth > 0 || link_stack.last().is_some_and(|l| !l.is_inline) {
                    continue;
                }
                if let Some(frame) = style_stack.pop() {
                    emit_style_conceal(
                        &mut result.conceal_groups,
                        line_index,
                        base_offset,
                        &frame,
                    );
                }
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) => {
                if image_depth > 0 {
                    continue;
                }
                if let Some(lr) = clip_range(raw_range) {
                    let raw = &slice[lr.start..lr.end];
                    let is_inline = link_type == LinkType::Inline
                        && raw.starts_with('[')
                        && raw.ends_with(')');
                    link_stack.push(OpenLinkFrame {
                        local_range: lr.clone(),
                        url: dest_url.into_string(),
                        is_inline,
                        max_child_end: lr.start.saturating_add(1),
                    });
                }
            }
            Event::End(TagEnd::Link) => {
                if image_depth > 0 {
                    continue;
                }
                if let Some(frame) = link_stack.pop() {
                    let full_abs =
                        (base_offset + frame.local_range.start)..(base_offset + frame.local_range.end);
                    if frame.is_inline {
                        let label_start_local = frame.local_range.start + 1;
                        let search_start = frame.max_child_end.max(label_start_local);
                        let label_end_local = slice
                            [search_start..frame.local_range.end]
                            .find("](")
                            .map(|rel| search_start + rel)
                            .unwrap_or(frame.local_range.end);

                        let label_abs =
                            (base_offset + label_start_local)..(base_offset + label_end_local);

                        result.links.push(MarkdownLink {
                            full_range: full_abs.clone(),
                            label_range: label_abs,
                            url: frame.url,
                            is_markdown_link: true,
                        });

                        let mut conceal_ranges = Vec::with_capacity(2);
                        conceal_ranges.push(
                            (base_offset + frame.local_range.start)
                                ..(base_offset + label_start_local),
                        );
                        if label_end_local < frame.local_range.end {
                            conceal_ranges.push(
                                (base_offset + label_end_local)
                                    ..(base_offset + frame.local_range.end),
                            );
                        }
                        result.conceal_groups.push(ConcealGroup {
                            line_index,
                            reveal_range: full_abs,
                            conceal_ranges,
                        });
                    } else {
                        let style = compute_style(&style_stack);
                        push_span(
                            &mut result.spans,
                            full_abs.clone(),
                            &slice[frame.local_range.start..frame.local_range.end],
                            style,
                        );
                        let raw = &slice[frame.local_range.start..frame.local_range.end];
                        let label_abs = if raw.starts_with('<') && raw.ends_with('>') && raw.len() >= 2 {
                            (base_offset + frame.local_range.start + 1)
                                ..(base_offset + frame.local_range.end - 1)
                        } else {
                            full_abs.clone()
                        };
                        result.links.push(MarkdownLink {
                            full_range: full_abs,
                            label_range: label_abs,
                            url: frame.url,
                            is_markdown_link: false,
                        });
                    }
                    last_emitted_local_end = last_emitted_local_end.max(frame.local_range.end);
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                if image_depth == 0 {
                    image_range = clip_range(raw_range);
                    image_url = Some(dest_url.into_string());
                    image_alt.clear();
                }
                image_depth += 1;
            }
            Event::End(TagEnd::Image) => {
                if image_depth > 0 {
                    image_depth -= 1;
                    if image_depth == 0 {
                        let url = image_url.take().unwrap_or_default();
                        let alt = std::mem::take(&mut image_alt);
                        if let Some(lr) = image_range.take() {
                            let full_abs = (base_offset + lr.start)..(base_offset + lr.end);
                            if !url.is_empty() {
                                result.images.push(MarkdownImage {
                                    line_index,
                                    full_range: full_abs.clone(),
                                    alt,
                                    url,
                                });
                            }
                            if let Some(link) = link_stack.last_mut() {
                                link.max_child_end = link.max_child_end.max(lr.end);
                            }
                            if !link_stack.last().is_some_and(|l| !l.is_inline) {
                                let style = compute_style(&style_stack);
                                push_span(
                                    &mut result.spans,
                                    full_abs,
                                    &slice[lr.start..lr.end],
                                    style,
                                );
                                last_emitted_local_end = last_emitted_local_end.max(lr.end);
                            }
                        }
                    }
                }
            }
            Event::Code(cow) => {
                if image_depth > 0 {
                    image_alt.push_str(&cow);
                    continue;
                }
                if link_stack.last().is_some_and(|l| !l.is_inline) {
                    continue;
                }
                if let Some(lr) = clip_range(raw_range) {
                    if let Some(link) = link_stack.last_mut() {
                        link.max_child_end = link.max_child_end.max(lr.end);
                    }
                    let raw = &slice[lr.start..lr.end];
                    let k = raw.bytes().take_while(|&b| b == b'`').count();
                    let inner_start = (lr.start + k).min(lr.end);
                    let inner_end = lr.end.saturating_sub(k).max(inner_start);

                    let abs_outer = (base_offset + lr.start)..(base_offset + lr.end);
                    let abs_inner = (base_offset + inner_start)..(base_offset + inner_end);

                    result.code_spans.push((abs_outer.clone(), abs_inner.clone()));

                    let mut style = compute_style(&style_stack);
                    style.inline_code = true;
                    push_span(
                        &mut result.spans,
                        abs_inner.clone(),
                        &slice[inner_start..inner_end],
                        style,
                    );

                    if k > 0 && inner_start > lr.start && lr.end > inner_end {
                        result.conceal_groups.push(ConcealGroup {
                            line_index,
                            reveal_range: abs_outer.clone(),
                            conceal_ranges: vec![
                                abs_outer.start..abs_inner.start,
                                abs_inner.end..abs_outer.end,
                            ],
                        });
                    }
                    last_emitted_local_end = last_emitted_local_end.max(lr.end);
                }
            }
            Event::Text(cow) => {
                if image_depth > 0 {
                    image_alt.push_str(&cow);
                    continue;
                }
                if link_stack.last().is_some_and(|l| !l.is_inline) {
                    continue;
                }
                if let Some(mut lr) = clip_range(raw_range) {
                    if let Some(link) = link_stack.last_mut() {
                        link.max_child_end = link.max_child_end.max(lr.end);
                    }

                    let raw_text = &slice[lr.start..lr.end];
                    // Case A: pulldown-cmark included the `\` inside `raw_range` for an escaped ASCII punctuation char
                    if raw_text.len() == 2
                        && raw_text.as_bytes()[0] == b'\\'
                        && raw_text.as_bytes()[1].is_ascii_punctuation()
                        && cow.as_ref().as_bytes() == &raw_text.as_bytes()[1..2]
                    {
                        let bs_start = base_offset + lr.start;
                        let bs_end = bs_start + 1;
                        result.conceal_groups.push(ConcealGroup {
                            line_index,
                            reveal_range: bs_start..(bs_start + 2),
                            conceal_ranges: vec![bs_start..bs_end],
                        });
                        lr.start += 1;
                    } else if lr.start > last_emitted_local_end
                        && slice.as_bytes()[lr.start - 1] == b'\\'
                        && slice.as_bytes()[lr.start].is_ascii_punctuation()
                    {
                        // Case B: pulldown-cmark omitted the preceding `\` byte from `raw_range`
                        let bs_local = lr.start - 1;
                        let bs_abs = base_offset + bs_local;
                        result.conceal_groups.push(ConcealGroup {
                            line_index,
                            reveal_range: bs_abs..(bs_abs + 2),
                            conceal_ranges: vec![bs_abs..(bs_abs + 1)],
                        });
                    }

                    let style = compute_style(&style_stack);
                    push_span(
                        &mut result.spans,
                        (base_offset + lr.start)..(base_offset + lr.end),
                        &slice[lr.start..lr.end],
                        style,
                    );
                    last_emitted_local_end = last_emitted_local_end.max(lr.end);
                }
            }
            Event::InlineHtml(_) | Event::Html(_) | Event::SoftBreak | Event::HardBreak => {
                if image_depth > 0 || link_stack.last().is_some_and(|l| !l.is_inline) {
                    continue;
                }
                if let Some(lr) = clip_range(raw_range) {
                    if let Some(link) = link_stack.last_mut() {
                        link.max_child_end = link.max_child_end.max(lr.end);
                    }
                    let style = compute_style(&style_stack);
                    push_span(
                        &mut result.spans,
                        (base_offset + lr.start)..(base_offset + lr.end),
                        &slice[lr.start..lr.end],
                        style,
                    );
                    last_emitted_local_end = last_emitted_local_end.max(lr.end);
                }
            }
            _ => {}
        }
    }

    result
}

fn emit_style_conceal(
    out: &mut Vec<ConcealGroup>,
    line_index: usize,
    base_offset: usize,
    frame: &OpenStyleFrame,
) {
    let lr = &frame.local_range;
    if lr.end - lr.start < frame.open_len + frame.close_len {
        return;
    }
    let abs_start = base_offset + lr.start;
    let abs_end = base_offset + lr.end;
    let open_range = abs_start..(abs_start + frame.open_len);
    let close_range = (abs_end - frame.close_len)..abs_end;
    out.push(ConcealGroup {
        line_index,
        reveal_range: abs_start..abs_end,
        conceal_ranges: vec![open_range, close_range],
    });
}

pub fn parse_inline_markdown(line: &str) -> Vec<StyledSpan> {
    parse_inline_slice(line, 0, 0).spans
}

pub fn parse_document(
    content: &str,
    skip_first_line: bool,
    is_code_note: bool,
) -> ParsedDocument {
    let mut doc = ParsedDocument::default();
    let mut open_fence_idx: Option<usize> = None;
    let mut last_body_end: usize = 0;

    let mut offset = 0usize;
    let mut last_line_index = 0usize;
    let mut last_raw_end = 0usize;

    // Pass 1: Line classification + CommonMark code fence pairing
    for (line_index, raw_line) in content.split('\n').enumerate() {
        let line_start = offset;
        let raw_end = line_start + raw_line.len();
        let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let clean_end = line_start + clean_line.len();

        last_line_index = line_index;
        last_raw_end = raw_end;

        if line_index == 0 && skip_first_line {
            doc.lines.push(ParsedLine {
                line_index,
                range: line_start..clean_end,
                raw_end,
                kind: LineKind::Normal,
                prefix_range: None,
                body_start: line_start,
                fence_idx: None,
            });
            offset = raw_end + 1;
            continue;
        }

        if is_code_note {
            doc.lines.push(ParsedLine {
                line_index,
                range: line_start..clean_end,
                raw_end,
                kind: LineKind::CodeBlockBody,
                prefix_range: None,
                body_start: line_start,
                fence_idx: None,
            });
            offset = raw_end + 1;
            continue;
        }

        if let Some(f_idx) = open_fence_idx {
            let open_char = doc.fences[f_idx].fence_char;
            let open_len = doc.fences[f_idx].fence_len;
            if is_closing_fence(clean_line, open_char, open_len) {
                let b = &mut doc.fences[f_idx];
                b.end_line = line_index;
                b.end_byte = raw_end;
                b.closed = true;
                b.body_end_byte = last_body_end.max(b.body_start_byte);
                open_fence_idx = None;

                doc.lines.push(ParsedLine {
                    line_index,
                    range: line_start..clean_end,
                    raw_end,
                    kind: LineKind::CodeFence,
                    prefix_range: Some(line_start..clean_end),
                    body_start: clean_end,
                    fence_idx: Some(f_idx),
                });
            } else {
                last_body_end = clean_end;
                doc.lines.push(ParsedLine {
                    line_index,
                    range: line_start..clean_end,
                    raw_end,
                    kind: LineKind::CodeBlockBody,
                    prefix_range: None,
                    body_start: line_start,
                    fence_idx: Some(f_idx),
                });
            }
            offset = raw_end + 1;
            continue;
        }

        if let Some((fence_char, fence_len, language)) = parse_fence_opener(clean_line) {
            let f_idx = doc.fences.len();
            let body_start_byte = if raw_end < content.len() {
                raw_end + 1
            } else {
                content.len()
            };
            last_body_end = body_start_byte;
            doc.fences.push(CodeFenceBlock {
                start_line: line_index,
                end_line: line_index,
                closed: false,
                fence_char,
                fence_len,
                language,
                start_byte: line_start,
                end_byte: raw_end,
                body_start_byte,
                body_end_byte: body_start_byte,
            });
            open_fence_idx = Some(f_idx);
            doc.lines.push(ParsedLine {
                line_index,
                range: line_start..clean_end,
                raw_end,
                kind: LineKind::CodeFence,
                prefix_range: Some(line_start..clean_end),
                body_start: clean_end,
                fence_idx: Some(f_idx),
            });
            offset = raw_end + 1;
            continue;
        }

        let trimmed = clean_line.trim_start();
        let (kind, prefix_range, body_start) = if trimmed.starts_with("//") {
            (LineKind::Comment, None, line_start)
        } else if let Some((lvl, pref_len)) = parse_heading_prefix(clean_line) {
            let p_end = line_start + pref_len;
            (LineKind::Heading(lvl), Some(line_start..p_end), p_end)
        } else if let Some(pref_len) = blockquote_prefix_len(clean_line) {
            let p_end = line_start + pref_len;
            (LineKind::BlockQuote, Some(line_start..p_end), p_end)
        } else if let Some(hr_rel) = horizontal_rule_range(clean_line) {
            (
                LineKind::HorizontalRule,
                Some((line_start + hr_rel.start)..(line_start + hr_rel.end)),
                clean_end,
            )
        } else {
            (LineKind::Normal, None, line_start)
        };

        doc.lines.push(ParsedLine {
            line_index,
            range: line_start..clean_end,
            raw_end,
            kind,
            prefix_range,
            body_start,
            fence_idx: None,
        });
        offset = raw_end + 1;
    }

    if let Some(f_idx) = open_fence_idx {
        let b = &mut doc.fences[f_idx];
        b.end_line = last_line_index;
        b.end_byte = last_raw_end;
        b.body_end_byte = last_body_end.max(b.body_start_byte);
    }

    // Pass 1.5: GFM pipe-table detection on Normal lines outside fenced code blocks
    if !is_code_note && doc.lines.len() >= 2 {
        let mut pipe_buf = Vec::new();
        let mut i = usize::from(skip_first_line);
        while i + 1 < doc.lines.len() {
            if doc.lines[i].kind != LineKind::Normal || doc.lines[i + 1].kind != LineKind::Normal {
                i += 1;
                continue;
            }
            let delim_slice = &content[doc.lines[i + 1].range.clone()];
            if !delim_slice.contains('|') || !delim_slice.contains('-') {
                i += 1;
                continue;
            }
            let Some(delim_cols) = parse_table_delimiter_row(delim_slice, &mut pipe_buf) else {
                i += 1;
                continue;
            };
            let header_slice = &content[doc.lines[i].range.clone()];
            let Some(header_pipes) = parse_table_row_pipes_into(header_slice, &mut pipe_buf) else {
                i += 1;
                continue;
            };
            if header_pipes.cell_count != delim_cols {
                i += 1;
                continue;
            }

            doc.lines[i].kind = LineKind::TableHeader;
            doc.lines[i + 1].kind = LineKind::TableDelimiter;
            let mut j = i + 2;
            while j < doc.lines.len() && doc.lines[j].kind == LineKind::Normal {
                let row_slice = &content[doc.lines[j].range.clone()];
                if parse_table_row_pipes_into(row_slice, &mut pipe_buf).is_none() {
                    break;
                }
                doc.lines[j].kind = LineKind::TableRow;
                j += 1;
            }
            i = j;
        }
    }

    // Pass 2: Inline markdown parsing for Normal / Heading / BlockQuote / TableHeader / TableRow body slices
    let mut inline_buf = String::with_capacity(256);
    for line in &doc.lines {
        if line.line_index == 0 && skip_first_line {
            continue;
        }
        if !matches!(
            line.kind,
            LineKind::Normal
                | LineKind::Heading(_)
                | LineKind::BlockQuote
                | LineKind::TableHeader
                | LineKind::TableRow
        ) {
            continue;
        }
        if line.body_start >= line.range.end {
            continue;
        }
        let body_slice = &content[line.body_start..line.range.end];
        let parsed =
            parse_inline_slice_with_buf(body_slice, line.body_start, line.line_index, &mut inline_buf);
        doc.inline_spans.extend(parsed.spans);
        doc.conceal_groups.extend(parsed.conceal_groups);
        doc.links.extend(parsed.links);
        doc.images.extend(parsed.images);
        doc.inline_code_spans.extend(parsed.code_spans);
    }

    doc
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
    if selected.len() < marker.len() * 2
        || !selected.starts_with(marker)
        || !selected.ends_with(marker)
    {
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

pub fn insert_markdown_link(
    content: &str,
    selection: (usize, usize),
) -> (String, (usize, usize)) {
    let a = clamp_char_boundary(content, selection.0);
    let b = clamp_char_boundary(content, selection.1);
    let (start, end) = if a <= b { (a, b) } else { (b, a) };

    let before = &content[..start];
    let selected = &content[start..end];
    let after = &content[end..];

    if selected.is_empty() {
        let mut out = String::with_capacity(content.len() + 7);
        out.push_str(before);
        out.push_str("[](url)");
        out.push_str(after);
        let caret = start + 1;
        return (out, (caret, caret));
    }

    if selected.starts_with("http://") || selected.starts_with("https://") {
        let mut out = String::with_capacity(content.len() + 4);
        out.push_str(before);
        out.push_str("[](");
        out.push_str(selected);
        out.push(')');
        out.push_str(after);
        let caret = start + 1;
        return (out, (caret, caret));
    }

    let mut out = String::with_capacity(content.len() + 7);
    out.push_str(before);
    out.push('[');
    out.push_str(selected);
    out.push_str("](url)");
    out.push_str(after);
    let url_start = start + 1 + selected.len() + 2;
    let url_end = url_start + 3;
    (out, (url_start, url_end))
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

fn cycle_single_heading_line(line: &str) -> String {
    if let Some(rest) = line.strip_prefix("###### ") {
        rest.to_string()
    } else if let Some(rest) = line.strip_prefix("##### ") {
        rest.to_string()
    } else if let Some(rest) = line.strip_prefix("#### ") {
        rest.to_string()
    } else if let Some(rest) = line.strip_prefix("### ") {
        rest.to_string()
    } else if let Some(rest) = line.strip_prefix("## ") {
        format!("### {rest}")
    } else if let Some(rest) = line.strip_prefix("# ") {
        format!("## {rest}")
    } else {
        format!("# {line}")
    }
}

pub fn cycle_heading_level(content: &str, line_index: usize) -> String {
    cycle_heading_lines(content, line_index, line_index)
}

pub fn cycle_heading_lines(content: &str, start_line: usize, end_line: usize) -> String {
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
        *line = cycle_single_heading_line(line);
    }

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

    let blocks: Vec<(usize, usize)> = find_code_fence_blocks_detailed(content)
        .into_iter()
        .map(|b| (b.start_line, b.end_line))
        .collect();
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

    fn assert_spans_valid(slice: &str, base: usize, spans: &[StyledSpan]) {
        let mut prev_end = base;
        for sp in spans {
            assert!(
                sp.range.start >= prev_end,
                "spans overlap or unsorted: prev_end={prev_end}, span={sp:?}"
            );
            assert!(sp.range.start < sp.range.end, "empty span: {sp:?}");
            let local_s = sp.range.start - base;
            let local_e = sp.range.end - base;
            assert_eq!(
                sp.text,
                &slice[local_s..local_e],
                "span text mismatch for {sp:?}"
            );
            prev_end = sp.range.end;
        }
    }

    fn assert_conceal_ranges_non_overlapping(groups: &[ConcealGroup]) {
        let mut all: Vec<Range<usize>> = groups
            .iter()
            .flat_map(|g| g.conceal_ranges.iter().cloned())
            .collect();
        all.sort_by_key(|r| (r.start, r.end));
        for w in all.windows(2) {
            assert!(
                w[0].end <= w[1].start,
                "overlapping conceal ranges: {:?} and {:?}",
                w[0],
                w[1]
            );
        }
    }

    #[test]
    fn classifies_lines_accurately() {
        assert_eq!(classify_line("plain text"), LineKind::Normal);
        assert_eq!(classify_line("# H1"), LineKind::Heading(1));
        assert_eq!(classify_line("## H2"), LineKind::Heading(2));
        assert_eq!(classify_line("### H3"), LineKind::Heading(3));
        assert_eq!(classify_line("#### H4"), LineKind::Heading(4));
        assert_eq!(classify_line("##### H5"), LineKind::Heading(5));
        assert_eq!(classify_line("###### H6"), LineKind::Heading(6));
        assert_eq!(classify_line("####### not heading"), LineKind::Normal);
        assert_eq!(classify_line("#tag"), LineKind::Normal);
        assert_eq!(classify_line("##"), LineKind::Heading(2));
        assert_eq!(classify_line("  // comment"), LineKind::Comment);
        assert_eq!(classify_line("```rust"), LineKind::CodeFence);
        assert_eq!(classify_line("~~~python"), LineKind::CodeFence);
        assert_eq!(classify_line("````md"), LineKind::CodeFence);
        assert_eq!(classify_line("```foo`bar"), LineKind::Normal);
        assert_eq!(classify_line("> quote"), LineKind::BlockQuote);
        assert_eq!(classify_line(">"), LineKind::BlockQuote);
        assert_eq!(classify_line("> > nested"), LineKind::BlockQuote);
        assert_eq!(classify_line(">= 5"), LineKind::Normal);
        assert_eq!(classify_line("---"), LineKind::HorizontalRule);
        assert_eq!(classify_line("***"), LineKind::HorizontalRule);
        assert_eq!(classify_line("___"), LineKind::HorizontalRule);
        assert_eq!(classify_line("- - -"), LineKind::HorizontalRule);
        assert_eq!(classify_line("--"), LineKind::Normal);
        assert_eq!(classify_line("--- text"), LineKind::Normal);
        assert_eq!(classify_line("***bold***"), LineKind::Normal);
    }

    #[test]
    fn parses_inline_styles_and_combinations() {
        let line = "a **bold** *it* ~~del~~ __und__ `code` ***both*** **_b2_**";
        let spans = parse_inline_markdown(line);
        assert_spans_valid(line, 0, &spans);
        let styled: Vec<(&str, InlineStyle)> =
            spans.iter().map(|s| (s.text.as_str(), s.style)).collect();

        assert!(styled.iter().any(|(t, s)| *t == "bold" && s.bold && !s.italic));
        assert!(styled.iter().any(|(t, s)| *t == "it" && s.italic && !s.bold));
        assert!(styled.iter().any(|(t, s)| *t == "del" && s.strikethrough));
        assert!(styled.iter().any(|(t, s)| *t == "und" && s.underline && !s.bold));
        assert!(styled.iter().any(|(t, s)| *t == "code" && s.inline_code));
        assert!(styled.iter().any(|(t, s)| *t == "both" && s.bold && s.italic));
        assert!(styled.iter().any(|(t, s)| *t == "b2" && s.bold && s.italic));

        let snake = parse_inline_markdown("snake_case_name");
        assert_eq!(snake.len(), 1);
        assert_eq!(snake[0].style, InlineStyle::default());
    }

    #[test]
    fn arithmetic_stars_do_not_trigger_italics() {
        let line = "2 * 3 * 4 = 24";
        let res = parse_inline_slice(line, 0, 0);
        assert_spans_valid(line, 0, &res.spans);
        assert!(res.spans.iter().all(|s| !s.style.italic && !s.style.bold));
        assert!(res.conceal_groups.is_empty());
        assert_eq!(res.spans.len(), 1);
        assert_eq!(res.spans[0].text, line);
    }

    #[test]
    fn backslash_escapes_stay_plain_and_conceal_backslash() {
        let line = r"\*not italic\* \`not code\` \[not link\]";
        let res = parse_inline_slice(line, 10, 2);
        assert_spans_valid(line, 10, &res.spans);
        assert_conceal_ranges_non_overlapping(&res.conceal_groups);

        assert!(res.spans.iter().all(|s| s.style == InlineStyle::default()));
        assert!(res.links.is_empty());
        assert!(res.code_spans.is_empty());
        // 6 escaped punctuation chars: \*, \*, \`, \`, \[, \]
        assert_eq!(res.conceal_groups.len(), 6);
        for g in &res.conceal_groups {
            assert_eq!(g.line_index, 2);
            assert_eq!(g.conceal_ranges.len(), 1);
            let r = &g.conceal_ranges[0];
            assert_eq!(&line[(r.start - 10)..(r.end - 10)], "\\");
        }
    }

    #[test]
    fn multi_backtick_inline_code_conceals_delimiters() {
        let line = "use ``a ` b`` here";
        let res = parse_inline_slice(line, 0, 0);
        assert_spans_valid(line, 0, &res.spans);
        assert_conceal_ranges_non_overlapping(&res.conceal_groups);

        let code = res
            .spans
            .iter()
            .find(|s| s.style.inline_code)
            .expect("expected inline code span");
        assert_eq!(code.text, "a ` b");
        assert_eq!(code.range, 6..11);

        assert_eq!(res.code_spans, vec![(4..13, 6..11)]);
        assert_eq!(res.conceal_groups.len(), 1);
        assert_eq!(res.conceal_groups[0].reveal_range, 4..13);
        assert_eq!(res.conceal_groups[0].conceal_ranges, vec![4..6, 11..13]);
    }

    #[test]
    fn nested_inline_formatting_and_triple_stars() {
        // **bold *and italic***
        let l1 = "**bold *and italic***";
        let r1 = parse_inline_slice(l1, 0, 0);
        assert_spans_valid(l1, 0, &r1.spans);
        assert_conceal_ranges_non_overlapping(&r1.conceal_groups);
        assert!(r1
            .spans
            .iter()
            .any(|s| s.text == "bold " && s.style.bold && !s.style.italic));
        assert!(r1
            .spans
            .iter()
            .any(|s| s.text == "and italic" && s.style.bold && s.style.italic));

        // **bold `code**` still bold**
        let l2 = "**bold `code**` still bold**";
        let r2 = parse_inline_slice(l2, 0, 0);
        assert_spans_valid(l2, 0, &r2.spans);
        assert_conceal_ranges_non_overlapping(&r2.conceal_groups);
        assert!(r2
            .spans
            .iter()
            .any(|s| s.text == "bold " && s.style.bold && !s.style.inline_code));
        assert!(r2
            .spans
            .iter()
            .any(|s| s.text == "code**" && s.style.bold && s.style.inline_code));
        assert!(r2
            .spans
            .iter()
            .any(|s| s.text == " still bold" && s.style.bold && !s.style.inline_code));

        // ***both***
        let l3 = "***both***";
        let r3 = parse_inline_slice(l3, 0, 0);
        assert_spans_valid(l3, 0, &r3.spans);
        assert_conceal_ranges_non_overlapping(&r3.conceal_groups);
        assert_eq!(r3.spans.len(), 1);
        assert_eq!(r3.spans[0].text, "both");
        assert_eq!(r3.spans[0].range, 3..7);
        assert!(r3.spans[0].style.bold && r3.spans[0].style.italic);
        // Combined conceal ranges should cover 0..3 and 7..10 without overlap
        let mut concealed: Vec<Range<usize>> = r3
            .conceal_groups
            .iter()
            .flat_map(|g| g.conceal_ranges.iter().cloned())
            .collect();
        concealed.sort_by_key(|r| r.start);
        let total_concealed_bytes: usize = concealed.iter().map(|r| r.end - r.start).sum();
        assert_eq!(total_concealed_bytes, 6);

        // __underline__ vs **bold** vs ~~strike~~
        let l4 = "__underline__ and **bold** and ~~strike~~";
        let r4 = parse_inline_slice(l4, 0, 0);
        assert_spans_valid(l4, 0, &r4.spans);
        assert_conceal_ranges_non_overlapping(&r4.conceal_groups);
        assert!(r4
            .spans
            .iter()
            .any(|s| s.text == "underline" && s.style.underline && !s.style.bold));
        assert!(r4
            .spans
            .iter()
            .any(|s| s.text == "bold" && s.style.bold && !s.style.underline));
        assert!(r4
            .spans
            .iter()
            .any(|s| s.text == "strike" && s.style.strikethrough));
    }

    #[test]
    fn sentinel_preserves_leading_block_markers_and_inline_starts() {
        for literal in ["# literal", "- literal", "> literal", "1. literal", "---"] {
            let res = parse_inline_slice(literal, 0, 0);
            assert_spans_valid(literal, 0, &res.spans);
            assert_eq!(res.spans.len(), 1, "expected single plain span for {literal:?}");
            assert_eq!(res.spans[0].text, literal);
            assert_eq!(res.spans[0].style, InlineStyle::default());
        }

        let leading_it = parse_inline_slice("*italic*", 0, 0);
        assert_eq!(leading_it.spans.len(), 1);
        assert!(leading_it.spans[0].style.italic);
        assert_eq!(leading_it.spans[0].range, 1..7);

        let leading_u = parse_inline_slice("_italic_", 0, 0);
        assert_eq!(leading_u.spans.len(), 1);
        assert!(leading_u.spans[0].style.italic);
        assert_eq!(leading_u.spans[0].range, 1..7);

        let leading_b = parse_inline_slice("**bold**", 0, 0);
        assert_eq!(leading_b.spans.len(), 1);
        assert!(leading_b.spans[0].style.bold);
        assert_eq!(leading_b.spans[0].range, 2..6);

        let leading_c = parse_inline_slice("`code`", 0, 0);
        assert_eq!(leading_c.spans.len(), 1);
        assert!(leading_c.spans[0].style.inline_code);
        assert_eq!(leading_c.spans[0].range, 1..5);

        let leading_l = parse_inline_slice("[link](https://a.com)", 0, 0);
        assert_eq!(leading_l.links.len(), 1);
        assert_eq!(leading_l.links[0].url, "https://a.com");
        assert_eq!(leading_l.links[0].label_range, 1..5);
    }

    #[test]
    fn markdown_links_produce_link_and_conceal_groups() {
        let line = "see [RustNotes](https://example.com) now";
        let res = parse_inline_slice(line, 5, 1);
        assert_spans_valid(line, 5, &res.spans);
        assert_conceal_ranges_non_overlapping(&res.conceal_groups);

        assert_eq!(res.links.len(), 1);
        let link = &res.links[0];
        assert!(link.is_markdown_link);
        assert_eq!(link.url, "https://example.com");
        assert_eq!(link.full_range, (5 + 4)..(5 + 36));
        assert_eq!(link.label_range, (5 + 5)..(5 + 14));
        assert_eq!(
            &line[(link.label_range.start - 5)..(link.label_range.end - 5)],
            "RustNotes"
        );

        assert_eq!(res.conceal_groups.len(), 1);
        let g = &res.conceal_groups[0];
        assert_eq!(g.line_index, 1);
        assert_eq!(g.reveal_range, (5 + 4)..(5 + 36));
        assert_eq!(g.conceal_ranges, vec![(5 + 4)..(5 + 5), (5 + 14)..(5 + 36)]);
    }

    #[test]
    fn commonmark_code_fences_and_parse_document() {
        let doc_text = concat!(
            "# Title\n",
            "> quote **bold**\n",
            "---\n",
            "````md\n",
            "```rust\n",
            "let x = 1;\n",
            "```\n",
            "````\n",
            "~~~py\n",
            "~~~not_closing\n",
            "print(1)\n",
            "~~~\n",
            "// comment **ignored**"
        );

        let fences = find_code_fence_blocks_detailed(doc_text);
        assert_eq!(fences.len(), 2);

        assert_eq!(fences[0].start_line, 3);
        assert_eq!(fences[0].end_line, 7);
        assert!(fences[0].closed);
        assert_eq!(fences[0].fence_char, '`');
        assert_eq!(fences[0].fence_len, 4);
        assert_eq!(fences[0].language, "md");
        assert_eq!(
            &doc_text[fences[0].body_start_byte..fences[0].body_end_byte],
            "```rust\nlet x = 1;\n```"
        );

        assert_eq!(fences[1].start_line, 8);
        assert_eq!(fences[1].end_line, 11);
        assert!(fences[1].closed);
        assert_eq!(fences[1].fence_char, '~');
        assert_eq!(fences[1].fence_len, 3);
        assert_eq!(fences[1].language, "py");
        assert_eq!(
            &doc_text[fences[1].body_start_byte..fences[1].body_end_byte],
            "~~~not_closing\nprint(1)"
        );

        let parsed = parse_document(doc_text, false, false);
        assert_eq!(parsed.fences, fences);
        assert_eq!(parsed.lines[0].kind, LineKind::Heading(1));
        assert_eq!(parsed.lines[0].prefix_range, Some(0..2));
        assert_eq!(parsed.lines[0].body_start, 2);

        assert_eq!(parsed.lines[1].kind, LineKind::BlockQuote);
        assert_eq!(
            &doc_text[parsed.lines[1].prefix_range.clone().unwrap()],
            "> "
        );
        assert!(parsed
            .inline_spans
            .iter()
            .any(|s| s.text == "bold" && s.style.bold));

        assert_eq!(parsed.lines[2].kind, LineKind::HorizontalRule);
        assert_eq!(
            &doc_text[parsed.lines[2].prefix_range.clone().unwrap()],
            "---"
        );

        assert_eq!(parsed.lines[3].kind, LineKind::CodeFence);
        assert_eq!(parsed.lines[3].fence_idx, Some(0));
        assert_eq!(parsed.lines[4].kind, LineKind::CodeBlockBody);
        assert_eq!(parsed.lines[4].fence_idx, Some(0));
        assert_eq!(parsed.lines[7].kind, LineKind::CodeFence);
        assert_eq!(parsed.lines[7].fence_idx, Some(0));

        assert_eq!(parsed.lines[12].kind, LineKind::Comment);
        // Comment line should not produce inline bold spans
        assert!(!parsed.inline_spans.iter().any(|s| s.text == "ignored"));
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
    fn insert_markdown_link_handles_text_url_and_empty_selection() {
        // Text selection
        let (out1, sel1) = insert_markdown_link("visit RustNotes now", (6, 15));
        assert_eq!(out1, "visit [RustNotes](url) now");
        assert_eq!(&out1[sel1.0..sel1.1], "url");

        // URL selection (https)
        let (out2, sel2) = insert_markdown_link("visit https://example.com now", (6, 25));
        assert_eq!(out2, "visit [](https://example.com) now");
        assert_eq!(sel2, (7, 7));

        // URL selection (http)
        let (out3, sel3) = insert_markdown_link("http://a.test", (0, 13));
        assert_eq!(out3, "[](http://a.test)");
        assert_eq!(sel3, (1, 1));

        // Empty selection
        let (out4, sel4) = insert_markdown_link("hello world", (6, 6));
        assert_eq!(out4, "hello [](url)world");
        assert_eq!(sel4, (7, 7));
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

        let multi = cycle_heading_lines("One\n\nTwo", 0, 2);
        assert_eq!(multi, "# One\n\n# Two");
        let multi2 = cycle_heading_lines(&multi, 0, 2);
        assert_eq!(multi2, "## One\n\n## Two");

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

        // Tilde and 4-backtick fences move as single units too
        let tilde_doc = "top\n~~~py\nprint(1)\n~~~\nbottom";
        let (tm, ts, te) = move_lines(tilde_doc, 2, 2, true);
        assert_eq!(tm, "~~~py\nprint(1)\n~~~\ntop\nbottom");
        assert_eq!((ts, te), (0, 2));

        let four_doc = "top\n````md\n```rs\nx\n```\n````\nbottom";
        let (fm, fs, fe) = move_lines(four_doc, 3, 3, true);
        assert_eq!(fm, "````md\n```rs\nx\n```\n````\ntop\nbottom");
        assert_eq!((fs, fe), (0, 4));
    }

    #[test]
    fn handles_utf8_escapes_html_generics_entities_and_formatted_links() {
        // Escaped backslash before emphasis + UTF-8 before escape + escape inside bold
        let s1 = r"café\*x\* and \\*em* and **\*b\***";
        let r1 = parse_inline_slice(s1, 0, 0);
        assert_spans_valid(s1, 0, &r1.spans);
        assert_conceal_ranges_non_overlapping(&r1.conceal_groups);
        assert!(r1.spans.iter().any(|s| s.text == "em" && s.style.italic));
        assert!(r1.spans.iter().any(|s| s.text == "*b" && s.style.bold));

        // Generics (<String>), entities (&amp;), trailing spaces preserved verbatim
        let s2 = "  Vec<String> &amp; ok   ";
        let r2 = parse_inline_slice(s2, 0, 0);
        assert_spans_valid(s2, 0, &r2.spans);
        assert_eq!(r2.spans.len(), 1);
        assert_eq!(r2.spans[0].text, s2);
        assert_eq!(r2.spans[0].range, 0..s2.len());

        // Link with formatted label + autolink
        let s3 = "[**RustNotes**](https://example.com) and <https://rust-lang.org>";
        let r3 = parse_inline_slice(s3, 0, 0);
        assert_spans_valid(s3, 0, &r3.spans);
        assert_conceal_ranges_non_overlapping(&r3.conceal_groups);
        assert_eq!(r3.links.len(), 2);
        assert!(r3.links[0].is_markdown_link);
        assert_eq!(r3.links[0].url, "https://example.com");
        assert_eq!(&s3[r3.links[0].label_range.clone()], "**RustNotes**");
        assert!(!r3.links[1].is_markdown_link);
        assert_eq!(r3.links[1].url, "https://rust-lang.org");
        assert!(r3
            .spans
            .iter()
            .any(|s| s.text == "RustNotes" && s.style.bold));

        // Nested underline + bold + triple underscore
        let s4 = "**__bu__** ___ui___";
        let r4 = parse_inline_slice(s4, 0, 0);
        assert_spans_valid(s4, 0, &r4.spans);
        assert_conceal_ranges_non_overlapping(&r4.conceal_groups);
        assert!(r4
            .spans
            .iter()
            .any(|s| s.text == "bu" && s.style.bold && s.style.underline));
        assert!(r4
            .spans
            .iter()
            .any(|s| s.text == "ui" && s.style.underline && s.style.italic && !s.style.bold));
    }

    #[test]
    fn parse_document_respects_skip_first_line_code_note_crlf_and_unclosed_fences() {
        // skip_first_line + CRLF + unclosed fence
        let text = "# Header **raw**\r\n## Sub **bold**\r\n```rs\r\nlet a = 1;";
        let doc = parse_document(text, true, false);
        assert_eq!(doc.lines.len(), 4);
        assert_eq!(doc.lines[0].kind, LineKind::Normal);
        assert_eq!(doc.lines[1].kind, LineKind::Heading(2));
        assert_eq!(doc.lines[2].kind, LineKind::CodeFence);
        assert_eq!(doc.lines[3].kind, LineKind::CodeBlockBody);
        assert!(!doc.inline_spans.iter().any(|s| s.text == "raw"));
        assert!(doc
            .inline_spans
            .iter()
            .any(|s| s.text == "bold" && s.style.bold));
        assert_eq!(doc.fences.len(), 1);
        assert!(!doc.fences[0].closed);
        assert_eq!(
            &text[doc.fences[0].body_start_byte..doc.fences[0].body_end_byte],
            "let a = 1;"
        );

        // is_code_note mode
        let code_doc = parse_document("Code: rust\n# not heading\n**not bold**", true, true);
        assert_eq!(code_doc.lines[0].kind, LineKind::Normal);
        assert_eq!(code_doc.lines[1].kind, LineKind::CodeBlockBody);
        assert_eq!(code_doc.lines[2].kind, LineKind::CodeBlockBody);
        assert!(code_doc.fences.is_empty());
        assert!(code_doc.inline_spans.is_empty());
    }

    #[test]
    fn parses_markdown_images_with_alt_text_and_ignores_fenced_code() {
        let text = concat!(
            "Intro line\n",
            "![App screenshot](images/img-1.png)\n",
            "```\n",
            "![Not an image](images/ignored.png)\n",
            "```\n",
            "Inline ![`code` alt](<images/with spaces.png>) end"
        );
        let doc = parse_document(text, false, false);
        assert_eq!(doc.images.len(), 2);

        assert_eq!(doc.images[0].line_index, 1);
        assert_eq!(doc.images[0].alt, "App screenshot");
        assert_eq!(doc.images[0].url, "images/img-1.png");
        assert_eq!(
            &text[doc.images[0].full_range.clone()],
            "![App screenshot](images/img-1.png)"
        );

        assert_eq!(doc.images[1].line_index, 5);
        assert_eq!(doc.images[1].alt, "code alt");
        assert_eq!(doc.images[1].url, "images/with spaces.png");
        assert_eq!(
            &text[doc.images[1].full_range.clone()],
            "![`code` alt](<images/with spaces.png>)"
        );
    }

    #[test]
    fn inline_fast_path_skips_only_truly_plain_slices() {
        // Plain prose and intraword underscores (e.g. math variables) skip pulldown-cmark
        for plain in [
            "Plain prose with numbers 12345 and punctuation.,:;?!",
            "cost_0: sprint_cost + 25 =",
            "single_underscore here",
            "a_b_c_d",
        ] {
            assert!(!needs_inline_markdown_parse(plain), "expected fast path for {plain:?}");
            let res = parse_inline_slice(plain, 0, 0);
            assert_eq!(res.spans.len(), 1);
            assert_eq!(res.spans[0].style, InlineStyle::default());
            assert_eq!(res.spans[0].text, plain);
            assert!(res.links.is_empty());
            assert!(res.images.is_empty());
        }

        // Real markdown emphasis, underline, strike, code, links, escapes must invoke parser
        for styled in [
            "**bold**",
            "*italic*",
            "_italic_",
            "__underlined__",
            "~~strike~~",
            "`code`",
            "[link](https://example.com)",
            "escaped \\*star\\*",
            "![alt](images/a.png)",
            "foo _bar_ baz",
        ] {
            assert!(needs_inline_markdown_parse(styled), "expected parser for {styled:?}");
        }
    }

    #[test]
    fn parses_gfm_pipe_tables_with_alignments_and_inline_styles() {
        let text = concat!(
            "| Feature | Status | Score |\n",
            "| :--- | :---: | ---: |\n",
            "| **Bold** | *italic* | `code` |\n",
            "| [Docs](https://example.com) | ~~old~~ | a \\| b |\n",
            "\n",
            "ColA | ColB\n",
            "--- | ---:\n",
            "val1 | val2\n",
            "Plain paragraph stops table\n",
            "| OnlyHeader |\n",
            "| --- |\n",
        );

        let doc = parse_document(text, false, false);
        assert_eq!(doc.lines[0].kind, LineKind::TableHeader);
        assert_eq!(doc.lines[1].kind, LineKind::TableDelimiter);
        assert_eq!(doc.lines[2].kind, LineKind::TableRow);
        assert_eq!(doc.lines[3].kind, LineKind::TableRow);
        assert_eq!(doc.lines[4].kind, LineKind::Normal);
        assert_eq!(doc.lines[5].kind, LineKind::TableHeader);
        assert_eq!(doc.lines[6].kind, LineKind::TableDelimiter);
        assert_eq!(doc.lines[7].kind, LineKind::TableRow);
        assert_eq!(doc.lines[8].kind, LineKind::Normal);
        assert_eq!(doc.lines[9].kind, LineKind::TableHeader);
        assert_eq!(doc.lines[10].kind, LineKind::TableDelimiter);

        // Inline styles inside table rows parse cleanly
        assert!(doc.inline_spans.iter().any(|s| s.text == "Bold" && s.style.bold));
        assert!(doc.inline_spans.iter().any(|s| s.text == "italic" && s.style.italic));
        assert!(doc.inline_spans.iter().any(|s| s.text == "code" && s.style.inline_code));
        assert!(doc.inline_spans.iter().any(|s| s.text == "old" && s.style.strikethrough));
        assert_eq!(doc.links.len(), 1);
        assert_eq!(doc.links[0].url, "https://example.com");
        assert_eq!(doc.inline_code_spans.len(), 1);

        // Delimiter lines must NOT have inline spans or conceal groups
        let delim1 = &doc.lines[1].range;
        assert!(
            !doc.inline_spans
                .iter()
                .any(|s| s.range.start >= delim1.start && s.range.end <= delim1.end),
            "TableDelimiter must not produce inline spans"
        );
        assert!(
            !doc.conceal_groups.iter().any(|g| g.line_index == 1),
            "TableDelimiter must not produce conceal groups"
        );
    }

    #[test]
    fn ignores_invalid_tables_code_fences_and_code_notes() {
        // Tables inside fenced code blocks stay CodeBlockBody
        let fenced = "```md\n| a | b |\n| --- | --- |\n| 1 | 2 |\n```\n~~~txt\na | b\n--- | ---\n~~~";
        let doc = parse_document(fenced, false, false);
        assert_eq!(doc.lines[1].kind, LineKind::CodeBlockBody);
        assert_eq!(doc.lines[2].kind, LineKind::CodeBlockBody);
        assert_eq!(doc.lines[3].kind, LineKind::CodeBlockBody);
        assert_eq!(doc.lines[6].kind, LineKind::CodeBlockBody);
        assert_eq!(doc.lines[7].kind, LineKind::CodeBlockBody);

        // Code note skips table parsing
        let code_note = "code: md\n| a | b |\n| --- | --- |\n| 1 | 2 |";
        let code_doc = parse_document(code_note, true, true);
        assert!(code_doc.lines[1..].iter().all(|l| l.kind == LineKind::CodeBlockBody));

        // Mismatched column counts and invalid delimiters stay Normal
        let invalid = concat!(
            "| a | b |\n",
            "| --- | --- | --- |\n",
            "\n",
            "| a | b |\n",
            "| : | --- |\n",
            "\n",
            "||\n",
            "| --- |\n",
        );
        let inv_doc = parse_document(invalid, false, false);
        assert!(
            inv_doc.lines.iter().all(|l| !l.kind.is_table()),
            "invalid tables must not be classified as table lines: {:?}",
            inv_doc.lines.iter().map(|l| l.kind).collect::<Vec<_>>()
        );

        // Header on skipped line 0 is not treated as table header
        let kw = "math: a | b\n--- | ---\n1 | 2";
        let kw_doc = parse_document(kw, true, false);
        assert_eq!(kw_doc.lines[0].kind, LineKind::Normal);
        assert_eq!(kw_doc.lines[1].kind, LineKind::Normal);
    }
}
