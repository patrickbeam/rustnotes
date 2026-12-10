use std::ops::Range;

use regex::RegexBuilder;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FindMode {
    #[default]
    Contains,
    MatchesWord,
    StartsWith,
    EndsWith,
    Regex,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FindQuery {
    pub pattern: String,
    pub mode: FindMode,
    pub case_sensitive: bool,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn has_left_word_boundary(content: &str, start: usize) -> bool {
    content[..start]
        .chars()
        .next_back()
        .is_none_or(|c| !is_word_char(c))
}

fn has_right_word_boundary(content: &str, end: usize) -> bool {
    content[end..]
        .chars()
        .next()
        .is_none_or(|c| !is_word_char(c))
}

pub fn find_matches(content: &str, query: &FindQuery) -> Result<Vec<Range<usize>>, String> {
    if query.pattern.is_empty() {
        return Ok(Vec::new());
    }

    let regex_source = match query.mode {
        FindMode::Regex => query.pattern.clone(),
        _ => regex::escape(&query.pattern),
    };

    let re = RegexBuilder::new(&regex_source)
        .case_insensitive(!query.case_sensitive)
        .build()
        .map_err(|e| e.to_string())?;

    let mut matches = Vec::new();
    for m in re.find_iter(content) {
        let range = m.range();
        let accepted = match query.mode {
            FindMode::Contains | FindMode::Regex => true,
            FindMode::MatchesWord => {
                has_left_word_boundary(content, range.start)
                    && has_right_word_boundary(content, range.end)
            }
            FindMode::StartsWith => has_left_word_boundary(content, range.start),
            FindMode::EndsWith => has_right_word_boundary(content, range.end),
        };
        if accepted {
            matches.push(range);
        }
    }

    Ok(matches)
}

pub fn replace_one(content: &str, range: Range<usize>, replacement: &str) -> String {
    if range.start > range.end
        || range.end > content.len()
        || !content.is_char_boundary(range.start)
        || !content.is_char_boundary(range.end)
    {
        return content.to_string();
    }
    let mut out = String::with_capacity(content.len() - (range.end - range.start) + replacement.len());
    out.push_str(&content[..range.start]);
    out.push_str(replacement);
    out.push_str(&content[range.end..]);
    out
}

pub fn replace_all(
    content: &str,
    query: &FindQuery,
    replacement: &str,
) -> Result<(String, usize), String> {
    if query.pattern.is_empty() {
        return Ok((content.to_string(), 0));
    }

    if query.mode == FindMode::Regex {
        let re = RegexBuilder::new(&query.pattern)
            .case_insensitive(!query.case_sensitive)
            .build()
            .map_err(|e| e.to_string())?;
        let mut out = String::with_capacity(content.len());
        let mut last = 0;
        let mut count = 0;
        for caps in re.captures_iter(content) {
            let m = caps.get(0).unwrap();
            out.push_str(&content[last..m.start()]);
            caps.expand(replacement, &mut out);
            last = m.end();
            count += 1;
        }
        out.push_str(&content[last..]);
        return Ok((out, count));
    }

    let matches = find_matches(content, query)?;
    if matches.is_empty() {
        return Ok((content.to_string(), 0));
    }

    let mut out = String::with_capacity(content.len());
    let mut last = 0;
    for range in &matches {
        out.push_str(&content[last..range.start]);
        out.push_str(replacement);
        last = range.end;
    }
    out.push_str(&content[last..]);
    Ok((out, matches.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_all_find_modes_and_case_sensitivity() {
        let text = "Note notebook footnote NOTE";

        let contains = find_matches(
            text,
            &FindQuery {
                pattern: "note".into(),
                mode: FindMode::Contains,
                case_sensitive: false,
            },
        )
        .unwrap();
        assert_eq!(contains.len(), 4);

        let exact_case = find_matches(
            text,
            &FindQuery {
                pattern: "Note".into(),
                mode: FindMode::Contains,
                case_sensitive: true,
            },
        )
        .unwrap();
        assert_eq!(exact_case, vec![0..4]);

        let word = find_matches(
            text,
            &FindQuery {
                pattern: "note".into(),
                mode: FindMode::MatchesWord,
                case_sensitive: false,
            },
        )
        .unwrap();
        assert_eq!(word, vec![0..4, 23..27]);

        let starts = find_matches(
            text,
            &FindQuery {
                pattern: "note".into(),
                mode: FindMode::StartsWith,
                case_sensitive: false,
            },
        )
        .unwrap();
        assert_eq!(starts, vec![0..4, 5..9, 23..27]);

        let ends = find_matches(
            text,
            &FindQuery {
                pattern: "note".into(),
                mode: FindMode::EndsWith,
                case_sensitive: false,
            },
        )
        .unwrap();
        assert_eq!(ends, vec![0..4, 18..22, 23..27]);
    }

    #[test]
    fn regex_find_error_and_replace_operations() {
        let err = find_matches(
            "abc",
            &FindQuery {
                pattern: "[unclosed".into(),
                mode: FindMode::Regex,
                case_sensitive: false,
            },
        );
        assert!(err.is_err());

        assert_eq!(replace_one("hello world", 6..11, "rust"), "hello rust");

        let (replaced, count) = replace_all(
            "foo 12 bar 34",
            &FindQuery {
                pattern: r"(\d+)".into(),
                mode: FindMode::Regex,
                case_sensitive: false,
            },
            "#$1",
        )
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(replaced, "foo #12 bar #34");
    }
}
