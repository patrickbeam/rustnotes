use chrono::{Datelike, Duration, Local, Utc, Weekday};
use uuid::Uuid;

use crate::extensions::{CommandType, ExtensionCommandInfo, ExtensionExecution};

struct BuiltinDef {
    name: &'static str,
    description: &'static str,
    command_type: CommandType,
}

const BUILTINS: &[BuiltinDef] = &[
    BuiltinDef { name: "today", description: "Insert today's date (YYYY-MM-DD)", command_type: CommandType::Insert },
    BuiltinDef { name: "tomorrow", description: "Insert tomorrow's date (YYYY-MM-DD)", command_type: CommandType::Insert },
    BuiltinDef { name: "yesterday", description: "Insert yesterday's date (YYYY-MM-DD)", command_type: CommandType::Insert },
    BuiltinDef { name: "business_day", description: "Insert next business day (optional +/-N days)", command_type: CommandType::Insert },
    BuiltinDef { name: "now", description: "Insert current local date and time", command_type: CommandType::Insert },
    BuiltinDef { name: "timestamp", description: "Insert current Unix timestamp in seconds", command_type: CommandType::Insert },
    BuiltinDef { name: "uuid", description: "Generate a random UUID v4", command_type: CommandType::Insert },
    BuiltinDef { name: "roll", description: "Roll dice (e.g. ::roll, ::roll(20), ::roll(2d6+1))", command_type: CommandType::Insert },
    BuiltinDef { name: "random", description: "Generate a random integer (::random, ::random(max), ::random(min, max))", command_type: CommandType::Insert },
    BuiltinDef { name: "lorem", description: "Insert Lorem Ipsum placeholder text", command_type: CommandType::Insert },
    BuiltinDef { name: "uppercase", description: "Convert line or argument to UPPERCASE", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "lowercase", description: "Convert line or argument to lowercase", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "title_case", description: "Convert line or argument to Title Case", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "camel_case", description: "Convert line or argument to camelCase", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "snake_case", description: "Convert line or argument to snake_case", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "kebab_case", description: "Convert line or argument to kebab-case", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "trim", description: "Trim leading and trailing whitespace", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "unquote", description: "Remove surrounding quotes from line or argument", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "base64_encode", description: "Base64-encode line or argument", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "base64_decode", description: "Base64-decode line or argument", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "url_encode", description: "Percent-encode line or argument for URLs", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "url_decode", description: "Percent-decode URL-encoded line or argument", command_type: CommandType::ReplaceLine },
    BuiltinDef { name: "sort_lines_az", description: "Sort all lines in note A-Z", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "sort_lines_za", description: "Sort all lines in note Z-A", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "sort_numbers", description: "Sort lines numerically", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "dedupe", description: "Remove duplicate lines while keeping order", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "reverse_lines", description: "Reverse order of lines in note", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "trim_lines", description: "Trim whitespace on every line in note", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "remove_empty", description: "Remove empty lines from note", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "json_format", description: "Pretty-print JSON content", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "json_minify", description: "Minify JSON content", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "csv_to_json", description: "Convert CSV lines to pretty JSON array", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "join_comma", description: "Join non-empty lines with commas", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "bullet_list", description: "Prefix non-empty lines with '- '", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "number_list", description: "Prefix non-empty lines with '1. ', '2. ', ...", command_type: CommandType::ReplaceAll },
    BuiltinDef { name: "word_count", description: "Insert word, line, and character counts for the note", command_type: CommandType::Insert },
    BuiltinDef { name: "wiki_random", description: "Open a random Wikipedia article", command_type: CommandType::OpenUrl },
];

pub fn builtin_commands() -> Vec<ExtensionCommandInfo> {
    BUILTINS
        .iter()
        .map(|def| ExtensionCommandInfo {
            name: def.name.to_owned(),
            description: def.description.to_owned(),
            extension_name: "Built-in".into(),
            command_type: def.command_type,
            is_js: false,
        })
        .collect()
}

pub fn parse_extension_trigger(line_before_cursor: &str) -> Option<(usize, String, Vec<String>)> {
    let bytes = line_before_cursor.as_bytes();
    let mut search_end = bytes.len();

    while let Some(pos) = line_before_cursor[..search_end].rfind("::") {
        let valid_boundary = if pos == 0 {
            true
        } else {
            let prev = line_before_cursor[..pos].chars().next_back()?;
            !prev.is_alphanumeric() && prev != '_' && prev != ':'
        };

        if !valid_boundary {
            search_end = pos;
            continue;
        }

        let after = &line_before_cursor[pos + 2..];
        if after.is_empty() {
            return Some((pos, String::new(), Vec::new()));
        }

        if let Some(open_paren) = after.find('(') {
            if !after.ends_with(')') {
                return None;
            }
            let cmd = &after[..open_paren];
            if cmd.is_empty() || !is_valid_cmd_name(cmd) {
                return None;
            }
            let raw_args = &after[open_paren + 1..after.len() - 1];
            let args = split_args(raw_args);
            return Some((pos, cmd.to_owned(), args));
        }

        if is_valid_cmd_name(after) {
            return Some((pos, after.to_owned(), Vec::new()));
        }

        return None;
    }

    None
}

fn is_valid_cmd_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn split_args(raw: &str) -> Vec<String> {
    if raw.trim().is_empty() {
        return Vec::new();
    }

    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quote: Option<char> = None;
    let mut escaped = false;

    for ch in raw.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && in_quote.is_some() {
            escaped = true;
            continue;
        }
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            } else {
                current.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            in_quote = Some(ch);
        } else if ch == ',' {
            args.push(current.trim().to_owned());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    args.push(current.trim().to_owned());
    args
}

pub fn execute_builtin(
    cmd_name: &str,
    params: &[String],
    current_line: &str,
    full_note: &str,
) -> Option<Result<ExtensionExecution, String>> {
    let key = cmd_name.trim().to_ascii_lowercase();
    let line_target = extract_line_target(current_line, params);
    let has_params = !params.is_empty();
    let note_cleaned = strip_trigger_from_note(full_note, cmd_name);

    let result = match key.as_str() {
        "today" => {
            let fmt = params.first().map(String::as_str).unwrap_or("%Y-%m-%d");
            Ok(ExtensionExecution {
                command_type: CommandType::Insert,
                payload: Local::now().format(fmt).to_string(),
            })
        }
        "tomorrow" => {
            let fmt = params.first().map(String::as_str).unwrap_or("%Y-%m-%d");
            Ok(ExtensionExecution {
                command_type: CommandType::Insert,
                payload: (Local::now() + Duration::days(1)).format(fmt).to_string(),
            })
        }
        "yesterday" => {
            let fmt = params.first().map(String::as_str).unwrap_or("%Y-%m-%d");
            Ok(ExtensionExecution {
                command_type: CommandType::Insert,
                payload: (Local::now() - Duration::days(1)).format(fmt).to_string(),
            })
        }
        "business_day" => {
            let offset: Result<i64, String> = params
                .first()
                .map(|s| s.parse::<i64>().map_err(|_| format!("Invalid business_day offset: {s}")))
                .transpose()
                .map(|opt| opt.unwrap_or(1));
            match offset {
                Ok(n) => {
                    let mut date = Local::now().date_naive();
                    let step = if n < 0 { -1 } else { 1 };
                    let mut remaining = if n == 0 { 0 } else { n.abs() };
                    while remaining > 0 {
                        date += Duration::days(step);
                        if !matches!(date.weekday(), Weekday::Sat | Weekday::Sun) {
                            remaining -= 1;
                        }
                    }
                    if n == 0 {
                        while matches!(date.weekday(), Weekday::Sat | Weekday::Sun) {
                            date += Duration::days(1);
                        }
                    }
                    Ok(ExtensionExecution {
                        command_type: CommandType::Insert,
                        payload: date.format("%Y-%m-%d").to_string(),
                    })
                }
                Err(e) => Err(e),
            }
        }
        "now" => {
            let fmt = params
                .first()
                .map(String::as_str)
                .unwrap_or("%Y-%m-%d %H:%M:%S");
            Ok(ExtensionExecution {
                command_type: CommandType::Insert,
                payload: Local::now().format(fmt).to_string(),
            })
        }
        "timestamp" => Ok(ExtensionExecution {
            command_type: CommandType::Insert,
            payload: Utc::now().timestamp().to_string(),
        }),
        "uuid" => Ok(ExtensionExecution {
            command_type: CommandType::Insert,
            payload: Uuid::new_v4().to_string(),
        }),
        "roll" => eval_roll(params).map(|payload| ExtensionExecution {
            command_type: CommandType::Insert,
            payload,
        }),
        "random" => eval_random(params).map(|payload| ExtensionExecution {
            command_type: CommandType::Insert,
            payload,
        }),
        "lorem" => Ok(ExtensionExecution {
            command_type: CommandType::Insert,
            payload: eval_lorem(params),
        }),
        "uppercase" => Ok(text_transform_result(has_params, line_target.to_uppercase())),
        "lowercase" => Ok(text_transform_result(has_params, line_target.to_lowercase())),
        "title_case" => Ok(text_transform_result(has_params, to_title_case(&line_target))),
        "camel_case" => Ok(text_transform_result(has_params, to_camel_case(&line_target))),
        "snake_case" => Ok(text_transform_result(has_params, to_snake_case(&line_target))),
        "kebab_case" => Ok(text_transform_result(has_params, to_kebab_case(&line_target))),
        "trim" => Ok(text_transform_result(has_params, line_target.trim().to_owned())),
        "unquote" => Ok(text_transform_result(has_params, unquote(&line_target))),
        "base64_encode" => Ok(text_transform_result(
            has_params,
            base64_encode(line_target.as_bytes()),
        )),
        "base64_decode" => base64_decode(line_target.trim()).and_then(|bytes| {
            String::from_utf8(bytes)
                .map(|s| text_transform_result(has_params, s))
                .map_err(|_| "Decoded Base64 is not valid UTF-8".into())
        }),
        "url_encode" => Ok(text_transform_result(has_params, percent_encode(&line_target))),
        "url_decode" => percent_decode(&line_target)
            .map(|s| text_transform_result(has_params, s)),
        "sort_lines_az" => {
            let mut lines: Vec<&str> = note_cleaned.lines().collect();
            lines.sort_by_key(|l| l.to_lowercase());
            Ok(ExtensionExecution {
                command_type: CommandType::ReplaceAll,
                payload: lines.join("\n"),
            })
        }
        "sort_lines_za" => {
            let mut lines: Vec<&str> = note_cleaned.lines().collect();
            lines.sort_by(|a, b| b.to_lowercase().cmp(&a.to_lowercase()));
            Ok(ExtensionExecution {
                command_type: CommandType::ReplaceAll,
                payload: lines.join("\n"),
            })
        }
        "sort_numbers" => {
            let mut lines: Vec<&str> = note_cleaned.lines().collect();
            lines.sort_by(|a, b| {
                let na = extract_leading_number(a);
                let nb = extract_leading_number(b);
                match (na, nb) {
                    (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => a.cmp(b),
                }
            });
            Ok(ExtensionExecution {
                command_type: CommandType::ReplaceAll,
                payload: lines.join("\n"),
            })
        }
        "dedupe" => {
            let mut seen = std::collections::HashSet::new();
            let mut out = Vec::new();
            for line in note_cleaned.lines() {
                if seen.insert(line) {
                    out.push(line);
                }
            }
            Ok(ExtensionExecution {
                command_type: CommandType::ReplaceAll,
                payload: out.join("\n"),
            })
        }
        "reverse_lines" => {
            let mut lines: Vec<&str> = note_cleaned.lines().collect();
            lines.reverse();
            Ok(ExtensionExecution {
                command_type: CommandType::ReplaceAll,
                payload: lines.join("\n"),
            })
        }
        "trim_lines" => {
            let out: Vec<&str> = note_cleaned.lines().map(str::trim).collect();
            Ok(ExtensionExecution {
                command_type: CommandType::ReplaceAll,
                payload: out.join("\n"),
            })
        }
        "remove_empty" => {
            let out: Vec<&str> = note_cleaned
                .lines()
                .filter(|line| !line.trim().is_empty())
                .collect();
            Ok(ExtensionExecution {
                command_type: CommandType::ReplaceAll,
                payload: out.join("\n"),
            })
        }
        "json_format" => {
            let src = if has_params {
                params.join(",")
            } else {
                note_cleaned.clone()
            };
            serde_json::from_str::<serde_json::Value>(src.trim())
                .and_then(|val| serde_json::to_string_pretty(&val))
                .map(|payload| ExtensionExecution {
                    command_type: if has_params {
                        CommandType::Insert
                    } else {
                        CommandType::ReplaceAll
                    },
                    payload,
                })
                .map_err(|err| format!("Invalid JSON: {err}"))
        }
        "json_minify" => {
            let src = if has_params {
                params.join(",")
            } else {
                note_cleaned.clone()
            };
            serde_json::from_str::<serde_json::Value>(src.trim())
                .and_then(|val| serde_json::to_string(&val))
                .map(|payload| ExtensionExecution {
                    command_type: if has_params {
                        CommandType::Insert
                    } else {
                        CommandType::ReplaceAll
                    },
                    payload,
                })
                .map_err(|err| format!("Invalid JSON: {err}"))
        }
        "csv_to_json" => csv_to_json(&note_cleaned).map(|payload| ExtensionExecution {
            command_type: CommandType::ReplaceAll,
            payload,
        }),
        "join_comma" => {
            let items: Vec<&str> = note_cleaned
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .collect();
            Ok(ExtensionExecution {
                command_type: CommandType::ReplaceAll,
                payload: items.join(", "),
            })
        }
        "bullet_list" => {
            let out: Vec<String> = note_cleaned
                .lines()
                .map(|line| {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        String::new()
                    } else if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
                        trimmed.to_owned()
                    } else {
                        format!("- {trimmed}")
                    }
                })
                .collect();
            Ok(ExtensionExecution {
                command_type: CommandType::ReplaceAll,
                payload: out.join("\n"),
            })
        }
        "number_list" => {
            let mut idx = 1usize;
            let out: Vec<String> = note_cleaned
                .lines()
                .map(|line| {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        String::new()
                    } else {
                        let numbered = format!("{idx}. {trimmed}");
                        idx += 1;
                        numbered
                    }
                })
                .collect();
            Ok(ExtensionExecution {
                command_type: CommandType::ReplaceAll,
                payload: out.join("\n"),
            })
        }
        "word_count" => {
            let words = note_cleaned.split_whitespace().count();
            let lines = if note_cleaned.is_empty() {
                0
            } else {
                note_cleaned.lines().count()
            };
            let chars = note_cleaned.chars().count();
            Ok(ExtensionExecution {
                command_type: CommandType::Insert,
                payload: format!("{words} words, {lines} lines, {chars} chars"),
            })
        }
        "wiki_random" => Ok(ExtensionExecution {
            command_type: CommandType::OpenUrl,
            payload: "https://en.wikipedia.org/wiki/Special:Random".into(),
        }),
        _ => return None,
    };

    Some(result)
}

fn text_transform_result(has_params: bool, payload: String) -> ExtensionExecution {
    ExtensionExecution {
        command_type: if has_params {
            CommandType::Insert
        } else {
            CommandType::ReplaceLine
        },
        payload,
    }
}

fn extract_line_target(current_line: &str, params: &[String]) -> String {
    if !params.is_empty() {
        return params.join(", ");
    }
    if let Some((pos, _, _)) = parse_extension_trigger(current_line.trim_end()) {
        current_line[..pos].trim_end().to_owned()
    } else {
        current_line.to_owned()
    }
}

fn strip_trigger_from_note(full_note: &str, cmd_name: &str) -> String {
    let needle = format!("::{cmd_name}");
    let mut kept = Vec::new();
    for line in full_note.lines() {
        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case(&needle)
            || (trimmed.to_ascii_lowercase().starts_with(&needle.to_ascii_lowercase())
                && trimmed.ends_with(')')
                && trimmed[needle.len()..].starts_with('('))
        {
            continue;
        }
        if let Some((pos, parsed_cmd, _)) = parse_extension_trigger(line.trim_end()) {
            if parsed_cmd.eq_ignore_ascii_case(cmd_name) {
                let prefix = line[..pos].trim_end();
                if !prefix.is_empty() {
                    kept.push(prefix.to_owned());
                }
                continue;
            }
        }
        kept.push(line.to_owned());
    }
    kept.join("\n")
}

fn random_u64() -> u64 {
    let bytes = Uuid::new_v4().into_bytes();
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

fn random_in_range(min: i64, max: i64) -> i64 {
    if min >= max {
        return min;
    }
    let span = (max as i128 - min as i128 + 1) as u128;
    let offset = (random_u64() as u128) % span;
    (min as i128 + offset as i128) as i64
}

fn eval_roll(params: &[String]) -> Result<String, String> {
    if params.is_empty() {
        return Ok(random_in_range(1, 6).to_string());
    }

    let spec = params[0].trim().to_ascii_lowercase();
    if let Ok(sides) = spec.parse::<i64>() {
        if sides < 1 {
            return Err("Dice sides must be >= 1".into());
        }
        return Ok(random_in_range(1, sides).to_string());
    }

    if let Some((count_str, rest)) = spec.split_once('d') {
        let count: usize = if count_str.is_empty() {
            1
        } else {
            count_str
                .parse()
                .map_err(|_| format!("Invalid dice count in '{spec}'"))?
        };
        if count == 0 || count > 100 {
            return Err("Dice count must be between 1 and 100".into());
        }

        let (sides_str, modifier): (&str, i64) = if let Some((s, m)) = rest.split_once('+') {
            (
                s,
                m.parse::<i64>()
                    .map_err(|_| format!("Invalid modifier in '{spec}'"))?,
            )
        } else if let Some((s, m)) = rest.split_once('-') {
            (
                s,
                -m.parse::<i64>()
                    .map_err(|_| format!("Invalid modifier in '{spec}'"))?,
            )
        } else {
            (rest, 0)
        };

        let sides: i64 = sides_str
            .parse()
            .map_err(|_| format!("Invalid dice sides in '{spec}'"))?;
        if sides < 1 {
            return Err("Dice sides must be >= 1".into());
        }

        let mut total: i64 = modifier;
        for _ in 0..count {
            total += random_in_range(1, sides);
        }
        return Ok(total.to_string());
    }

    Err(format!("Invalid roll format '{spec}' (try ::roll, ::roll(20), or ::roll(2d6+1))"))
}

fn eval_random(params: &[String]) -> Result<String, String> {
    match params.len() {
        0 => Ok(random_in_range(1, 100).to_string()),
        1 => {
            let max: i64 = params[0]
                .parse()
                .map_err(|_| format!("Invalid max value: {}", params[0]))?;
            if max < 1 {
                Ok(random_in_range(max, 1).to_string())
            } else {
                Ok(random_in_range(1, max).to_string())
            }
        }
        _ => {
            let a: i64 = params[0]
                .parse()
                .map_err(|_| format!("Invalid min value: {}", params[0]))?;
            let b: i64 = params[1]
                .parse()
                .map_err(|_| format!("Invalid max value: {}", params[1]))?;
            let (min, max) = if a <= b { (a, b) } else { (b, a) };
            Ok(random_in_range(min, max).to_string())
        }
    }
}

fn eval_lorem(params: &[String]) -> String {
    const LOREM_WORDS: &[&str] = &[
        "Lorem", "ipsum", "dolor", "sit", "amet", "consectetur", "adipiscing", "elit", "sed",
        "do", "eiusmod", "tempor", "incididunt", "ut", "labore", "et", "dolore", "magna",
        "aliqua", "Ut", "enim", "ad", "minim", "veniam", "quis", "nostrud", "exercitation",
        "ullamco", "laboris", "nisi", "ut", "aliquip", "ex", "ea", "commodo", "consequat",
        "Duis", "aute", "irure", "dolor", "in", "reprehenderit", "in", "voluptate", "velit",
        "esse", "cillum", "dolore", "eu", "fugiat", "nulla", "pariatur",
    ];

    let count = params
        .first()
        .and_then(|s| s.parse::<usize>().ok())
        .map(|n| n.clamp(1, 500))
        .unwrap_or(LOREM_WORDS.len());

    let words: Vec<&str> = (0..count)
        .map(|i| LOREM_WORDS[i % LOREM_WORDS.len()])
        .collect();
    let mut out = words.join(" ");
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}

fn split_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut prev_was_lower = false;

    for ch in input.chars() {
        if ch.is_alphanumeric() {
            if ch.is_uppercase() && prev_was_lower && !cur.is_empty() {
                words.push(cur.clone());
                cur.clear();
            }
            cur.push(ch);
            prev_was_lower = ch.is_lowercase();
        } else {
            if !cur.is_empty() {
                words.push(cur.clone());
                cur.clear();
            }
            prev_was_lower = false;
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

fn to_title_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut start_of_word = true;
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            if start_of_word {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                start_of_word = false;
            } else {
                for low in ch.to_lowercase() {
                    out.push(low);
                }
            }
        } else {
            out.push(ch);
            start_of_word = true;
        }
    }
    out
}

fn to_camel_case(input: &str) -> String {
    let words = split_words(input);
    let mut out = String::new();
    for (idx, word) in words.iter().enumerate() {
        let lower = word.to_lowercase();
        if idx == 0 {
            out.push_str(&lower);
        } else {
            let mut chars = lower.chars();
            if let Some(first) = chars.next() {
                for up in first.to_uppercase() {
                    out.push(up);
                }
                out.push_str(chars.as_str());
            }
        }
    }
    out
}

fn to_snake_case(input: &str) -> String {
    split_words(input)
        .into_iter()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join("_")
}

fn to_kebab_case(input: &str) -> String {
    split_words(input)
        .into_iter()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join("-")
}

fn unquote(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"')
            || (first == b'\'' && last == b'\'')
            || (first == b'`' && last == b'`')
        {
            return trimmed[1..trimmed.len() - 1].to_owned();
        }
    }
    if trimmed.starts_with('\u{201C}') && trimmed.ends_with('\u{201D}') {
        return trimmed
            .trim_start_matches('\u{201C}')
            .trim_end_matches('\u{201D}')
            .to_owned();
    }
    trimmed.to_owned()
}

pub(crate) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);

    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }

    out
}

pub(crate) fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if cleaned.len() % 4 != 0 {
        return Err("Invalid Base64 length".into());
    }

    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for chunk in cleaned.chunks_exact(4) {
        let v0 = decode_b64_char(chunk[0])?;
        let v1 = decode_b64_char(chunk[1])?;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        let v2 = if pad2 { 0 } else { decode_b64_char(chunk[2])? };
        let v3 = if pad3 { 0 } else { decode_b64_char(chunk[3])? };

        let triple = ((v0 as u32) << 18) | ((v1 as u32) << 12) | ((v2 as u32) << 6) | (v3 as u32);
        out.push(((triple >> 16) & 0xFF) as u8);
        if !pad2 {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if !pad3 {
            out.push((triple & 0xFF) as u8);
        }
    }

    Ok(out)
}

fn decode_b64_char(b: u8) -> Result<u8, String> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(format!("Invalid Base64 character: '{}'", b as char)),
    }
}

pub(crate) fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        }
    }
    out
}

pub(crate) fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("Truncated percent-escape sequence".into());
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| "Invalid percent-escape bytes".to_owned())?;
            let val = u8::from_str_radix(hex, 16)
                .map_err(|_| format!("Invalid percent-escape '%{hex}'"))?;
            out.push(val);
            i += 3;
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "Decoded URL string is not valid UTF-8".into())
}

fn extract_leading_number(line: &str) -> Option<f64> {
    let trimmed = line.trim();
    let token = trimmed.split_whitespace().next()?;
    let cleaned = token.trim_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != '-');
    cleaned.parse::<f64>().ok()
}

fn csv_to_json(input: &str) -> Result<String, String> {
    let non_empty: Vec<&str> = input
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if non_empty.is_empty() {
        return Ok("[]".into());
    }

    let headers = parse_csv_row(non_empty[0]);
    if headers.is_empty() {
        return Err("CSV header row is empty".into());
    }

    let mut rows = Vec::new();
    for line in &non_empty[1..] {
        let cells = parse_csv_row(line);
        let mut obj = serde_json::Map::new();
        for (idx, header) in headers.iter().enumerate() {
            let val = cells.get(idx).cloned().unwrap_or_default();
            obj.insert(header.clone(), serde_json::Value::String(val));
        }
        rows.push(serde_json::Value::Object(obj));
    }

    serde_json::to_string_pretty(&serde_json::Value::Array(rows))
        .map_err(|err| format!("Failed to serialize CSV JSON: {err}"))
}

fn parse_csv_row(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current.push(ch);
            }
        } else if ch == '"' && current.trim().is_empty() {
            current.clear();
            in_quotes = true;
        } else if ch == ',' {
            cells.push(current.trim().to_owned());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    cells.push(current.trim().to_owned());
    cells
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_count_exceeds_thirty() {
        assert!(builtin_commands().len() >= 30);
    }

    #[test]
    fn trigger_parser_handles_bare_and_parameterized_commands() {
        assert_eq!(parse_extension_trigger("plain text"), None);
        assert_eq!(parse_extension_trigger("std::fmt"), None);
        assert_eq!(
            parse_extension_trigger("::today"),
            Some((0, "today".into(), vec![]))
        );
        assert_eq!(
            parse_extension_trigger("prefix ::roll(2d6+1)"),
            Some((7, "roll".into(), vec!["2d6+1".into()]))
        );
        assert_eq!(
            parse_extension_trigger("  ::random(10, 20)"),
            Some((2, "random".into(), vec!["10".into(), "20".into()]))
        );
        assert_eq!(
            parse_extension_trigger("::uppercase(\"hello, world\")"),
            Some((0, "uppercase".into(), vec!["hello, world".into()]))
        );
    }

    #[test]
    fn case_encoding_and_line_builtins_work() {
        let up = execute_builtin("uppercase", &[], "hello world ::uppercase", "").unwrap().unwrap();
        assert_eq!(up.command_type, CommandType::ReplaceLine);
        assert_eq!(up.payload, "HELLO WORLD");

        let camel = execute_builtin("camel_case", &["hello_world test".into()], "", "").unwrap().unwrap();
        assert_eq!(camel.command_type, CommandType::Insert);
        assert_eq!(camel.payload, "helloWorldTest");

        let snake = execute_builtin("snake_case", &["helloWorldTest".into()], "", "").unwrap().unwrap();
        assert_eq!(snake.payload, "hello_world_test");

        let kebab = execute_builtin("kebab_case", &["Hello World".into()], "", "").unwrap().unwrap();
        assert_eq!(kebab.payload, "hello-world");

        let enc = execute_builtin("base64_encode", &["AntiNote!".into()], "", "").unwrap().unwrap();
        assert_eq!(enc.payload, "QW50aU5vdGUh");
        let dec = execute_builtin("base64_decode", &[enc.payload], "", "").unwrap().unwrap();
        assert_eq!(dec.payload, "AntiNote!");

        let uenc = execute_builtin("url_encode", &["a b&c=1".into()], "", "").unwrap().unwrap();
        assert_eq!(uenc.payload, "a%20b%26c%3D1");
        let udec = execute_builtin("url_decode", &[uenc.payload], "", "").unwrap().unwrap();
        assert_eq!(udec.payload, "a b&c=1");
    }

    #[test]
    fn note_wide_transforms_and_csv_json_work() {
        let sorted = execute_builtin("sort_lines_az", &[], "", "banana\napple\ncherry\n::sort_lines_az")
            .unwrap()
            .unwrap();
        assert_eq!(sorted.command_type, CommandType::ReplaceAll);
        assert_eq!(sorted.payload, "apple\nbanana\ncherry");

        let nums = execute_builtin("sort_numbers", &[], "", "10\n2\n30\n1")
            .unwrap()
            .unwrap();
        assert_eq!(nums.payload, "1\n2\n10\n30");

        let deduped = execute_builtin("dedupe", &[], "", "a\nb\na\nc\nb")
            .unwrap()
            .unwrap();
        assert_eq!(deduped.payload, "a\nb\nc");

        let csv = execute_builtin("csv_to_json", &[], "", "name,city\nAlice,\"New York\"\nBob,Tokyo")
            .unwrap()
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&csv.payload).unwrap();
        assert_eq!(parsed[0]["name"], "Alice");
        assert_eq!(parsed[0]["city"], "New York");
        assert_eq!(parsed[1]["city"], "Tokyo");

        let json_min = execute_builtin("json_minify", &[], "", "{\n  \"a\": 1,\n  \"b\": 2\n}")
            .unwrap()
            .unwrap();
        assert_eq!(json_min.payload, r#"{"a":1,"b":2}"#);

        let wiki = execute_builtin("wiki_random", &[], "", "").unwrap().unwrap();
        assert_eq!(wiki.command_type, CommandType::OpenUrl);
        assert!(wiki.payload.contains("wikipedia.org"));
    }
}
