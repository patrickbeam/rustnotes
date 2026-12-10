use std::collections::HashMap;
use std::ops::Range;

use crate::engine::markdown::{classify_line, LineKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedLink {
    pub range: Range<usize>,
    pub full_url: String,
    pub short_display: String,
    pub duplicate_index: Option<usize>,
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

fn scan_line_for_links(
    line: &str,
    line_offset: usize,
    counts: &mut HashMap<String, usize>,
    out: &mut Vec<DetectedLink>,
) {
    let bytes = line.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'`' {
            if let Some(close_rel) = line[i + 1..].find('`') {
                i = i + 1 + close_rel + 1;
                continue;
            }
            i += 1;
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
                let mut end = i + slen;
                while end < bytes.len() {
                    let b = bytes[end];
                    if b.is_ascii_whitespace()
                        || matches!(b, b'<' | b'>' | b'"' | b'\'' | b'`')
                    {
                        break;
                    }
                    end += 1;
                }
                let candidate = trim_trailing_url_punct(&line[i..end]);
                let after_scheme = &candidate[slen..];
                if !after_scheme.is_empty() && !after_scheme.starts_with('/') {
                    let full_url = candidate.to_string();
                    let entry = counts.entry(full_url.clone()).or_insert(0);
                    *entry += 1;
                    let count = *entry;
                    let base_short = shorten_url(&full_url);
                    let (short_display, duplicate_index) = if count > 1 {
                        (format!("{base_short} [{count}]"), Some(count))
                    } else {
                        (base_short, None)
                    };
                    out.push(DetectedLink {
                        range: (line_offset + i)..(line_offset + i + candidate.len()),
                        full_url,
                        short_display,
                        duplicate_index,
                    });
                    i += candidate.len();
                    continue;
                }
            }
        }

        let ch_len = rem.chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
}

pub fn detect_links(content: &str, disabled: bool) -> Vec<DetectedLink> {
    if disabled || content.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut in_fence = false;
    let mut offset = 0;

    for raw_line in content.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if classify_line(line) == LineKind::CodeFence {
            in_fence = !in_fence;
        } else if !in_fence {
            scan_line_for_links(line, offset, &mut counts, &mut out);
        }
        offset += raw_line.len() + 1;
    }

    out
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
}
