use std::collections::HashMap;
use std::ops::Range;

use crate::engine::markdown::{parse_document, LineKind, ParsedDocument};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedLink {
    pub range: Range<usize>,
    pub label_range: Range<usize>,
    pub full_url: String,
    pub short_display: String,
    pub duplicate_index: Option<usize>,
    pub is_markdown_link: bool,
}

struct RawDetectedLink {
    range: Range<usize>,
    label_range: Range<usize>,
    full_url: String,
    is_markdown_link: bool,
}

fn trim_trailing_url_punct(raw: &str) -> &str {
    let mut s = raw;
    while let Some(last) = s.chars().next_back() {
        let strip = match last {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => s.matches(')').count() > s.matches('(').count(),
            ']' => s.matches(']').count() > s.matches('[').count(),
            '}' => s.matches('}').count() > s.matches('{').count(),
            _ => false,
        };
        if strip {
            s = &s[..s.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    s
}

fn shorten_url(full_url: &str) -> String {
    let without_scheme = full_url
        .strip_prefix("https://")
        .or_else(|| full_url.strip_prefix("http://"))
        .unwrap_or(full_url);

    let (raw_host, rest) = match without_scheme.find(['/', '?', '#']) {
        Some(idx) => (&without_scheme[..idx], &without_scheme[idx..]),
        None => (without_scheme, ""),
    };

    let host = if raw_host.len() >= 4 && raw_host[..4].eq_ignore_ascii_case("www.") {
        &raw_host[4..]
    } else {
        raw_host
    };

    if rest.is_empty() || rest == "/" {
        return host.to_string();
    }

    let path_only = match rest.find(['?', '#']) {
        Some(idx) => &rest[..idx],
        None => rest,
    };

    let segments: Vec<&str> = path_only.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return format!("{host}/...");
    }

    let last = *segments.last().unwrap();
    let display_tail = if last.chars().count() > 36 {
        let end_byte = last
            .char_indices()
            .nth(33)
            .map_or(last.len(), |(idx, _)| idx);
        format!("{}...", &last[..end_byte])
    } else {
        last.to_string()
    };

    if segments.len() == 1 && path_only.len() == rest.len() && last.chars().count() <= 24 {
        format!("{host}/{display_tail}")
    } else {
        format!("{host}/.../{display_tail}")
    }
}

fn merge_sorted_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.retain(|r| r.start < r.end);
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = merged.last_mut() {
            if r.start <= last.end {
                last.end = last.end.max(r.end);
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

fn skip_range_at(skip_ranges: &[Range<usize>], abs_pos: usize) -> Option<&Range<usize>> {
    let idx = skip_ranges.partition_point(|r| r.end <= abs_pos);
    skip_ranges
        .get(idx)
        .filter(|r| abs_pos >= r.start && abs_pos < r.end)
}

fn next_skip_start_after(skip_ranges: &[Range<usize>], abs_pos: usize) -> Option<usize> {
    let idx = skip_ranges.partition_point(|r| r.end <= abs_pos);
    skip_ranges.get(idx).map(|r| r.start)
}

fn scan_line_for_bare_urls(
    line: &str,
    line_offset: usize,
    skip_ranges: &[Range<usize>],
    out: &mut Vec<RawDetectedLink>,
) {
    if line.len() < 8 {
        return;
    }
    let bytes = line.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let Some(rel) = line[i..].find("http") else {
            break;
        };
        i += rel;
        let abs = line_offset + i;
        if let Some(skip) = skip_range_at(skip_ranges, abs) {
            let next_i = skip.end.saturating_sub(line_offset).min(bytes.len());
            i = next_i.max(i + 4);
            continue;
        }

        let rem = &line[i..];
        let scheme_len = if rem.starts_with("https://") {
            Some(8)
        } else if rem.starts_with("http://") {
            Some(7)
        } else {
            None
        };

        if let Some(slen) = scheme_len {
            let prev_alnum = line[..i]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
            if !prev_alnum {
                let stop_limit = next_skip_start_after(skip_ranges, abs + slen)
                    .map(|s| s.saturating_sub(line_offset).min(bytes.len()))
                    .unwrap_or(bytes.len());
                let mut end = (i + slen).min(stop_limit);
                while end < stop_limit {
                    let b = bytes[end];
                    if b.is_ascii_whitespace()
                        || matches!(b, b'<' | b'>' | b'"' | b'\'' | b'`' | b'|')
                    {
                        break;
                    }
                    end += 1;
                }
                let candidate = trim_trailing_url_punct(&line[i..end]);
                let after_scheme = &candidate[slen..];
                if !after_scheme.is_empty() && !after_scheme.starts_with('/') {
                    let range = (line_offset + i)..(line_offset + i + candidate.len());
                    out.push(RawDetectedLink {
                        label_range: range.clone(),
                        range,
                        full_url: candidate.to_string(),
                        is_markdown_link: false,
                    });
                    i += candidate.len();
                    continue;
                }
            }
        }

        i += 4;
    }
}

pub fn detect_links_from_doc(
    content: &str,
    doc: &ParsedDocument,
    disabled: bool,
) -> Vec<DetectedLink> {
    if disabled || content.is_empty() {
        return Vec::new();
    }

    let mut skip_ranges: Vec<Range<usize>> =
        Vec::with_capacity(doc.inline_code_spans.len() + doc.links.len() + doc.images.len());
    for (outer, _inner) in &doc.inline_code_spans {
        skip_ranges.push(outer.clone());
    }
    for link in &doc.links {
        skip_ranges.push(link.full_range.clone());
    }
    for image in &doc.images {
        skip_ranges.push(image.full_range.clone());
    }
    let skip_ranges = merge_sorted_ranges(skip_ranges);

    let mut candidates: Vec<RawDetectedLink> = Vec::with_capacity(doc.links.len());
    for link in &doc.links {
        candidates.push(RawDetectedLink {
            range: link.full_range.clone(),
            label_range: link.label_range.clone(),
            full_url: link.url.clone(),
            is_markdown_link: link.is_markdown_link,
        });
    }

    for line in &doc.lines {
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
        if line.body_start >= line.range.end || line.range.end > content.len() {
            continue;
        }
        let body = &content[line.body_start..line.range.end];
        scan_line_for_bare_urls(body, line.body_start, &skip_ranges, &mut candidates);
    }

    candidates.sort_by_key(|c| (c.range.start, c.range.end));

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::with_capacity(candidates.len());
    for c in candidates {
        let (short_display, duplicate_index) = if c.is_markdown_link {
            let label = content.get(c.label_range.clone()).unwrap_or("");
            let display = if !label.is_empty() {
                label.to_string()
            } else {
                shorten_url(&c.full_url)
            };
            (display, None)
        } else {
            let entry = counts.entry(c.full_url.clone()).or_insert(0);
            *entry += 1;
            let count = *entry;
            let base_short = shorten_url(&c.full_url);
            if count > 1 {
                (format!("{base_short} [{count}]"), Some(count))
            } else {
                (base_short, None)
            }
        };

        out.push(DetectedLink {
            range: c.range,
            label_range: c.label_range,
            full_url: c.full_url,
            short_display,
            duplicate_index,
            is_markdown_link: c.is_markdown_link,
        });
    }

    out
}

pub fn detect_links(content: &str, disabled: bool) -> Vec<DetectedLink> {
    if disabled || content.is_empty() {
        return Vec::new();
    }
    let doc = parse_document(content, false, false);
    detect_links_from_doc(content, &doc, false)
}

pub fn link_at_offset(links: &[DetectedLink], byte_offset: usize) -> Option<&DetectedLink> {
    links
        .iter()
        .find(|link| byte_offset >= link.range.start && byte_offset < link.range.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_and_shortens_urls_skipping_code_blocks_and_inline_code() {
        let content = "Docs: https://antinote.io/user-manual/link-shortening.\n\
                       Inline `https://ignored.example/inline`\n\
                       ```\n\
                       https://ignored.example/fenced\n\
                       ```\n\
                       Home: https://www.antinote.io/";
        let links = detect_links(content, false);
        assert_eq!(links.len(), 2);
        assert_eq!(
            links[0].full_url,
            "https://antinote.io/user-manual/link-shortening"
        );
        assert_eq!(links[0].short_display, "antinote.io/.../link-shortening");
        assert_eq!(links[0].duplicate_index, None);
        assert_eq!(&content[links[0].range.clone()], links[0].full_url);

        assert_eq!(links[1].full_url, "https://www.antinote.io/");
        assert_eq!(links[1].short_display, "antinote.io");

        assert!(detect_links(content, true).is_empty());
    }

    #[test]
    fn tracks_duplicate_urls_and_offset_lookup() {
        let content = "A https://example.com/a/b and B https://example.com/a/b and C https://example.com/a/b";
        let links = detect_links(content, false);
        assert_eq!(links.len(), 3);
        assert_eq!(links[0].duplicate_index, None);
        assert_eq!(links[0].short_display, "example.com/.../b");
        assert_eq!(links[1].duplicate_index, Some(2));
        assert_eq!(links[1].short_display, "example.com/.../b [2]");
        assert_eq!(links[2].duplicate_index, Some(3));
        assert_eq!(links[2].short_display, "example.com/.../b [3]");

        let mid = links[1].range.start + 3;
        assert_eq!(link_at_offset(&links, mid), Some(&links[1]));
        assert_eq!(link_at_offset(&links, 0), None);
    }

    #[test]
    fn preserves_balanced_parentheses_in_urls() {
        let content = "(see https://en.wikipedia.org/wiki/Rust_(programming_language))";
        let links = detect_links(content, false);
        assert_eq!(links.len(), 1);
        assert_eq!(
            links[0].full_url,
            "https://en.wikipedia.org/wiki/Rust_(programming_language)"
        );
    }

    #[test]
    fn detects_markdown_links_without_double_detecting_bare_urls() {
        let content = "See [Docs](https://example.com/guide) and https://example.com/raw";
        let links = detect_links(content, false);
        assert_eq!(links.len(), 2);

        assert!(links[0].is_markdown_link);
        assert_eq!(&content[links[0].range.clone()], "[Docs](https://example.com/guide)");
        assert_eq!(&content[links[0].label_range.clone()], "Docs");
        assert_eq!(links[0].full_url, "https://example.com/guide");
        assert_eq!(links[0].short_display, "Docs");
        assert_eq!(links[0].duplicate_index, None);

        assert!(!links[1].is_markdown_link);
        assert_eq!(&content[links[1].range.clone()], "https://example.com/raw");
        assert_eq!(links[1].label_range, links[1].range);
        assert_eq!(links[1].full_url, "https://example.com/raw");
        assert_eq!(links[1].short_display, "example.com/raw");
    }

    #[test]
    fn skips_multi_backtick_inline_code_and_tilde_or_four_backtick_fences() {
        let content = concat!(
            "Inline ``https://ignored.example/multi``\n",
            "~~~txt\n",
            "https://ignored.example/tilde\n",
            "~~~\n",
            "````md\n",
            "```\n",
            "https://ignored.example/four-backtick\n",
            "```\n",
            "````\n",
            "Visible https://kept.example/ok"
        );
        let links = detect_links(content, false);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].full_url, "https://kept.example/ok");
        assert!(!links[0].is_markdown_link);
    }

    #[test]
    fn skips_urls_inside_markdown_images() {
        let content = "![shot](https://example.com/pic.png) and https://example.com/page";
        let links = detect_links(content, false);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].full_url, "https://example.com/page");
    }
}
