use crate::domain::note::KeywordKind;
use crate::domain::settings::Settings;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteHeader {
    pub kind: Option<KeywordKind>,
    pub title: Option<String>,
    pub code_language: Option<String>,
    pub raw_keyword: Option<String>,
    pub body_start_line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashKeywordItem {
    pub shortcut_num: usize,
    pub kind: KeywordKind,
    pub main_keyword: String,
    pub description: &'static str,
}

fn default_keyword_name(kind: KeywordKind) -> &'static str {
    match kind {
        KeywordKind::List => "list",
        KeywordKind::Math => "math",
        KeywordKind::Sum => "sum",
        KeywordKind::Average => "avg",
        KeywordKind::Count => "count",
        KeywordKind::Code => "code",
    }
}

fn keyword_description(kind: KeywordKind) -> &'static str {
    match kind {
        KeywordKind::List => "Checklists, bullets, and numbered lists",
        KeywordKind::Math => "Inline calculator, variables, and conversions",
        KeywordKind::Sum => "Running sum of numbers in the note",
        KeywordKind::Average => "Running average of numbers in the note",
        KeywordKind::Count => "Item, line, word, character, and readability counts",
        KeywordKind::Code => "Syntax-highlighted code scratchpad",
    }
}

fn split_keyword_line(line: &str) -> (&str, Option<&str>) {
    let trimmed = line.trim();
    if let Some((before, after)) = trimmed.split_once(':') {
        (before.trim(), Some(after.trim()))
    } else {
        (trimmed, None)
    }
}

pub fn parse_header(content: &str, settings: &Settings) -> NoteHeader {
    if !settings.enable_keywords {
        return NoteHeader::default();
    }

    let first_line = content.lines().next().unwrap_or("");
    let (keyword_token, rest_opt) = split_keyword_line(first_line);
    if keyword_token.is_empty() {
        return NoteHeader::default();
    }

    let Some(kind) = settings.keyword_aliases.resolve(keyword_token) else {
        return NoteHeader::default();
    };

    let rest = rest_opt.unwrap_or("");
    let (title, code_language) = match kind {
        KeywordKind::Code => {
            let lang = if rest.is_empty() {
                settings.default_code_language.clone()
            } else {
                rest.to_string()
            };
            (None, Some(lang))
        }
        _ => {
            let title = if rest.is_empty() {
                None
            } else {
                Some(rest.to_string())
            };
            (title, None)
        }
    };

    NoteHeader {
        kind: Some(kind),
        title,
        code_language,
        raw_keyword: Some(keyword_token.to_string()),
        body_start_line: 1,
    }
}

pub fn slash_command_items(settings: &Settings) -> Vec<SlashKeywordItem> {
    KeywordKind::ALL
        .into_iter()
        .enumerate()
        .map(|(idx, kind)| {
            let main_keyword = settings
                .keyword_aliases
                .primary_for(kind)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default_keyword_name(kind))
                .to_string();
            SlashKeywordItem {
                shortcut_num: idx + 1,
                kind,
                main_keyword,
                description: keyword_description(kind),
            }
        })
        .collect()
}

pub fn apply_slash_keyword(content: &str, kind: KeywordKind, settings: &Settings) -> String {
    let main_kw = settings
        .keyword_aliases
        .primary_for(kind)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_keyword_name(kind));

    let (first_line, sep, tail) = match content.find('\n') {
        Some(idx) => {
            let raw_first = &content[..idx];
            if let Some(stripped) = raw_first.strip_suffix('\r') {
                (stripped, "\r\n", Some(&content[idx + 1..]))
            } else {
                (raw_first, "\n", Some(&content[idx + 1..]))
            }
        }
        None => (content, "", None),
    };

    let (kw_token, rest_opt) = split_keyword_line(first_line);
    if settings.keyword_aliases.resolve(kw_token).is_some() {
        let new_first = match rest_opt {
            Some(rest) if !rest.is_empty() => format!("{main_kw}: {rest}"),
            _ => main_kw.to_string(),
        };
        return match tail {
            Some(rest_doc) => format!("{new_first}{sep}{rest_doc}"),
            None => new_first,
        };
    }

    if first_line.trim() == "/" {
        return match tail {
            Some(rest_doc) => format!("{main_kw}{sep}{rest_doc}"),
            None => main_kw.to_string(),
        };
    }

    format!("{main_kw}\n{content}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_titled_headers() {
        let settings = Settings::default();

        let h1 = parse_header("list : Today's Tasks\n- [ ] Milk", &settings);
        assert_eq!(h1.kind, Some(KeywordKind::List));
        assert_eq!(h1.title.as_deref(), Some("Today's Tasks"));
        assert_eq!(h1.code_language, None);
        assert_eq!(h1.raw_keyword.as_deref(), Some("list"));
        assert_eq!(h1.body_start_line, 1);

        let h2 = parse_header("math: Budget\n10 + 20 =", &settings);
        assert_eq!(h2.kind, Some(KeywordKind::Math));
        assert_eq!(h2.title.as_deref(), Some("Budget"));
        assert_eq!(h2.body_start_line, 1);

        let h3 = parse_header("AVG\n10\n20", &settings);
        assert_eq!(h3.kind, Some(KeywordKind::Average));
        assert_eq!(h3.title, None);
        assert_eq!(h3.raw_keyword.as_deref(), Some("AVG"));
        assert_eq!(h3.body_start_line, 1);
    }

    #[test]
    fn parses_code_header_with_explicit_and_default_language() {
        let settings = Settings::default();

        let py = parse_header("code: py\nprint(1)", &settings);
        assert_eq!(py.kind, Some(KeywordKind::Code));
        assert_eq!(py.title, None);
        assert_eq!(py.code_language.as_deref(), Some("py"));
        assert_eq!(py.body_start_line, 1);

        let def = parse_header("code\nfn main() {}", &settings);
        assert_eq!(def.kind, Some(KeywordKind::Code));
        assert_eq!(def.title, None);
        assert_eq!(def.code_language.as_deref(), Some("rs"));
        assert_eq!(def.body_start_line, 1);

        let empty_colon = parse_header("code:   \nfn main() {}", &settings);
        assert_eq!(empty_colon.code_language.as_deref(), Some("rs"));
    }

    #[test]
    fn disabled_keywords_and_non_keyword_lines_return_empty_header() {
        let mut settings = Settings::default();
        assert_eq!(parse_header("hello world\nsecond", &settings), NoteHeader::default());
        assert_eq!(parse_header("math 2 + 2 =", &settings), NoteHeader::default());
        assert_eq!(parse_header("", &settings), NoteHeader::default());

        settings.enable_keywords = false;
        assert_eq!(parse_header("math: Budget\n1 + 1 =", &settings), NoteHeader::default());
    }

    #[test]
    fn custom_aliases_resolve_in_header_and_slash_items() {
        let mut settings = Settings::default();
        settings.keyword_aliases.math = vec!["calc".into(), "math".into()];

        let header = parse_header("calc: Taxes\n100 + 15% =", &settings);
        assert_eq!(header.kind, Some(KeywordKind::Math));
        assert_eq!(header.title.as_deref(), Some("Taxes"));
        assert_eq!(header.raw_keyword.as_deref(), Some("calc"));

        let items = slash_command_items(&settings);
        assert_eq!(items.len(), 6);
        assert_eq!(items[0].shortcut_num, 1);
        assert_eq!(items[0].kind, KeywordKind::List);
        assert_eq!(items[1].shortcut_num, 2);
        assert_eq!(items[1].kind, KeywordKind::Math);
        assert_eq!(items[1].main_keyword, "calc");
        assert_eq!(items[3].main_keyword, "avg");
        assert_eq!(items[5].shortcut_num, 6);
        assert_eq!(items[5].kind, KeywordKind::Code);
    }

    #[test]
    fn apply_slash_keyword_handles_replace_slash_and_prepend() {
        let settings = Settings::default();

        assert_eq!(
            apply_slash_keyword("math: Monthly Budget\n10 + 5 =", KeywordKind::Sum, &settings),
            "sum: Monthly Budget\n10 + 5 ="
        );

        assert_eq!(
            apply_slash_keyword("list\nBuy milk", KeywordKind::Count, &settings),
            "count\nBuy milk"
        );

        assert_eq!(
            apply_slash_keyword("/", KeywordKind::Math, &settings),
            "math"
        );

        assert_eq!(
            apply_slash_keyword("  / \n10 + 20 =", KeywordKind::Math, &settings),
            "math\n10 + 20 ="
        );

        assert_eq!(
            apply_slash_keyword("Buy milk\nBuy eggs", KeywordKind::List, &settings),
            "list\nBuy milk\nBuy eggs"
        );

        assert_eq!(
            apply_slash_keyword("", KeywordKind::Code, &settings),
            "code\n"
        );
    }
}
