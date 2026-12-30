use std::collections::BTreeMap;

use crate::engine::math::{
    evaluate_single_line_with_lookup, format_number, is_currency_symbol_char, parse_locale_number,
    MathContext, MathLineResult, VarLookup,
};

#[derive(Clone, Debug)]
pub struct SumResult {
    pub total: f64,
    pub formatted_total: String,
    pub line_calcs: BTreeMap<usize, MathLineResult>,
    pub counted_numbers: Vec<(usize, f64)>,
}

#[derive(Clone, Debug)]
pub struct AvgResult {
    pub average: Option<f64>,
    pub count: usize,
    pub sum: f64,
    pub formatted_average: String,
    pub counted_numbers: Vec<(usize, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CountResult {
    pub items: usize,
    pub lines: usize,
    pub words: usize,
    pub characters: usize,
    pub reading_ease: f64,
    pub grade_level: f64,
}

pub fn evaluate_sum_note(
    content: &str,
    body_start_line: usize,
    ctx: &MathContext,
) -> SumResult {
    let mut total = 0.0_f64;
    let mut line_calcs: BTreeMap<usize, MathLineResult> = BTreeMap::new();
    let mut counted_numbers: Vec<(usize, f64)> = Vec::new();
    let mut vars = VarLookup::default();
    let mut last_ans: Option<f64> = None;

    for (line_index, line) in content.lines().enumerate() {
        if line_index < body_start_line {
            continue;
        }
        let trimmed_start = line.trim_start();
        if trimmed_start.is_empty() || trimmed_start.starts_with("//") {
            continue;
        }
        let trimmed = trimmed_start.trim_end();

        // 1. Lines ending in `=` or variable assignments (`:`) evaluated via math engine.
        if let Some(res) =
            evaluate_single_line_with_lookup(line_index, line, &vars, last_ans, total, ctx)
        {
            last_ans = Some(res.value);
            if let Some(ref var_name) = res.variable_name {
                vars.insert(var_name, res.value);
            }
            if !res.is_total {
                total += res.value;
                counted_numbers.push((line_index, res.value));
            }
            line_calcs.insert(line_index, res);
            continue;
        }

        // 2. Lines with mid-line `=` (that don't end in `=`): extract numbers after `=`.
        let extract_slice = if !trimmed.ends_with('=') {
            if let Some((_, after_eq)) = trimmed.rsplit_once('=') {
                after_eq
            } else {
                trimmed
            }
        } else {
            trimmed
        };

        // 3. Extract all standalone numbers (US/EU decimals, negative numbers).
        for num in extract_numbers_from_text(extract_slice) {
            total += num;
            counted_numbers.push((line_index, num));
            last_ans = Some(num);
        }
    }

    let clean_total = if total == 0.0 { 0.0 } else { total };
    let formatted_total =
        format_number(clean_total, ctx.significant_digits, ctx.thousands_separator);

    SumResult {
        total: clean_total,
        formatted_total,
        line_calcs,
        counted_numbers,
    }
}

pub fn evaluate_avg_note(
    content: &str,
    body_start_line: usize,
    ctx: &MathContext,
) -> AvgResult {
    let sum_res = evaluate_sum_note(content, body_start_line, ctx);
    let count = sum_res.counted_numbers.len();
    let sum = sum_res.total;

    let (average, formatted_average) = if count > 0 {
        let avg = sum / (count as f64);
        let clean_avg = if avg == 0.0 { 0.0 } else { avg };
        (
            Some(clean_avg),
            format_number(clean_avg, ctx.significant_digits, ctx.thousands_separator),
        )
    } else {
        (None, "—".to_string())
    };

    AvgResult {
        average,
        count,
        sum,
        formatted_average,
        counted_numbers: sum_res.counted_numbers,
    }
}

pub fn evaluate_count_note(content: &str, body_start_line: usize) -> CountResult {
    let body_lines: Vec<&str> = content.lines().skip(body_start_line).collect();
    let lines = body_lines.len();
    let items = body_lines.iter().filter(|l| !l.trim().is_empty()).count();
    let body_text = body_lines.join("\n");
    let characters = body_text.chars().count();

    let word_tokens: Vec<&str> = body_lines
        .iter()
        .flat_map(|l| l.split_whitespace())
        .collect();
    let words = word_tokens.len();

    if words == 0 {
        return CountResult {
            items,
            lines,
            words: 0,
            characters,
            reading_ease: 0.0,
            grade_level: 0.0,
        };
    }

    let sentences = count_sentences(&body_text).max(1) as f64;
    let syllables: usize = word_tokens.iter().map(|w| count_syllables(w)).sum();
    let syllables_f = (syllables.max(1)) as f64;
    let words_f = words as f64;

    let words_per_sentence = words_f / sentences;
    let syllables_per_word = syllables_f / words_f;

    let reading_ease =
        (206.835 - 1.015 * words_per_sentence - 84.6 * syllables_per_word).clamp(0.0, 100.0);
    let grade_level =
        (0.39 * words_per_sentence + 11.8 * syllables_per_word - 15.59).max(0.0);

    CountResult {
        items,
        lines,
        words,
        characters,
        reading_ease,
        grade_level,
    }
}

fn extract_numbers_from_text(text: &str) -> Vec<f64> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let mut i = 0;
    let mut numbers = Vec::new();

    while i < n {
        let ch = chars[i].1;
        let prev_is_alnum = i > 0 && chars[i - 1].1.is_alphanumeric();

        // Check for optional leading minus attached to a number (or currency symbol + number)
        let (is_neg, num_start_idx) = if (ch == '-' || ch == '−') && !prev_is_alnum {
            let mut look = i + 1;
            if look < n && is_currency_symbol_char(chars[look].1) {
                look += 1;
            }
            if look < n
                && (chars[look].1.is_ascii_digit()
                    || (chars[look].1 == '.'
                        && look + 1 < n
                        && chars[look + 1].1.is_ascii_digit()))
            {
                (true, look)
            } else {
                i += 1;
                continue;
            }
        } else if ch.is_ascii_digit()
            || (ch == '.' && i + 1 < n && chars[i + 1].1.is_ascii_digit())
        {
            (false, i)
        } else {
            i += 1;
            continue;
        };

        let start_byte = chars[num_start_idx].0;
        let mut end_idx = num_start_idx;
        while end_idx < n {
            let c = chars[end_idx].1;
            if c.is_ascii_digit() {
                end_idx += 1;
            } else if (c == '.' || c == ',')
                && end_idx + 1 < n
                && chars[end_idx + 1].1.is_ascii_digit()
            {
                end_idx += 1;
            } else {
                break;
            }
        }

        let end_byte = if end_idx < n { chars[end_idx].0 } else { text.len() };
        let slice = &text[start_byte..end_byte];
        if let Some(mut val) = parse_locale_number(slice) {
            if is_neg {
                val = -val;
            }
            if val == 0.0 {
                val = 0.0;
            }
            numbers.push(val);
        }

        i = end_idx;
    }

    numbers
}

fn count_sentences(text: &str) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut sentences = 0usize;
    let mut in_terminator = false;
    let mut saw_word_since_term = false;

    for (i, &ch) in chars.iter().enumerate() {
        if ch.is_alphanumeric() {
            saw_word_since_term = true;
            in_terminator = false;
            continue;
        }

        let is_decimal_dot = ch == '.'
            && i > 0
            && i + 1 < n
            && chars[i - 1].is_ascii_digit()
            && chars[i + 1].is_ascii_digit();

        if matches!(ch, '.' | '!' | '?') && !is_decimal_dot {
            if !in_terminator && saw_word_since_term {
                sentences += 1;
                in_terminator = true;
                saw_word_since_term = false;
            }
        } else if !ch.is_whitespace() && !matches!(ch, '"' | '\'' | ')' | ']' | '”' | '’') {
            in_terminator = false;
        }
    }

    sentences
}

fn count_syllables(word: &str) -> usize {
    let letters: Vec<char> = word
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_lowercase())
        .collect();

    if letters.is_empty() {
        return usize::from(word.chars().any(|c| c.is_alphanumeric()));
    }
    if letters.len() <= 3 {
        return 1;
    }

    let is_vowel = |c: char| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y');
    let mut count = 0usize;
    let mut prev_vowel = false;

    for &c in &letters {
        let v = is_vowel(c);
        if v && !prev_vowel {
            count += 1;
        }
        prev_vowel = v;
    }

    // Subtract silent trailing 'e', except for consonant + "le" (e.g. "table", "simple")
    let len = letters.len();
    if letters[len - 1] == 'e' {
        let is_consonant_le =
            len >= 3 && letters[len - 2] == 'l' && !is_vowel(letters[len - 3]);
        if !is_consonant_le && count > 1 {
            count -= 1;
        }
    }

    count.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::settings::Settings;
    use crate::engine::keyword::parse_header;

    fn approx_eq(a: f64, b: f64, eps: f64) {
        assert!(
            (a - b).abs() <= eps,
            "expected {a} to be within {eps} of {b}"
        );
    }

    #[test]
    fn sum_note_combines_inline_math_midline_equals_and_freeform_numbers() {
        let ctx = MathContext::default();
        let settings = Settings::default();
        let content = "\
sum: Trip Expenses
// ignored 9999
Hotel 3 * 120 =
Budget = 500 for food
Coffee $4.50 and pastry $3.50
Refund -$20.00
European toll 1.000,25
";
        let header = parse_header(content, &settings);
        let res = evaluate_sum_note(content, header.body_start_line, &ctx);

        // Line 2: 3 * 120 = 360 (only answer added, recorded in line_calcs)
        assert_eq!(res.line_calcs[&2].value, 360.0);
        // Line 3: 500
        // Line 4: 4.50 + 3.50 = 8.0
        // Line 5: -20.0
        // Line 6: 1000.25
        // Total = 360 + 500 + 8 - 20 + 1000.25 = 1848.25
        approx_eq(res.total, 1848.25, 1e-9);
        assert_eq!(res.formatted_total, "1,848.25");
        assert_eq!(res.counted_numbers.len(), 6);
    }

    #[test]
    fn sum_note_handles_variables_and_prevents_double_counting_operands() {
        let ctx = MathContext::default();
        let content = "\
sum
rate: 25
4 hours * rate =
Already solved 10 + 20 = 30
- 50
";
        let res = evaluate_sum_note(content, 1, &ctx);
        // Line 1: rate: 25 -> 25
        // Line 2: 4 * 25 = 100 -> 100
        // Line 3: mid-line `=` -> 30 (NOT 10 + 20 + 30)
        // Line 4: `- 50` (bullet dash with space) -> +50
        // Total = 25 + 100 + 30 + 50 = 205
        approx_eq(res.total, 205.0, 1e-9);
        assert_eq!(res.line_calcs.len(), 2);
    }

    #[test]
    fn avg_note_computes_mean_and_handles_empty() {
        let ctx = MathContext::default();
        let content = "\
avg: Scores
// skip 1000
Alice 90
Bob 80
Charlie 100
";
        let res = evaluate_avg_note(content, 1, &ctx);
        assert_eq!(res.count, 3);
        approx_eq(res.sum, 270.0, 1e-9);
        approx_eq(res.average.unwrap(), 90.0, 1e-9);
        assert_eq!(res.formatted_average, "90.00");

        let empty = evaluate_avg_note("avg\n// nothing here\n", 1, &ctx);
        assert_eq!(empty.count, 0);
        assert_eq!(empty.average, None);
        assert_eq!(empty.sum, 0.0);
    }

    #[test]
    fn count_note_counts_items_lines_words_chars_and_readability() {
        let content = "\
count: Essay
The quick brown fox jumps over the lazy dog.

Simple sentences are easy to read!
";
        let res = evaluate_count_note(content, 1);
        assert_eq!(res.lines, 3);
        assert_eq!(res.items, 2);
        assert_eq!(res.words, 15);
        let expected_chars =
            "The quick brown fox jumps over the lazy dog.\n\nSimple sentences are easy to read!"
                .chars()
                .count();
        assert_eq!(res.characters, expected_chars);
        assert!(res.reading_ease > 60.0 && res.reading_ease <= 100.0);
        assert!(res.grade_level >= 0.0 && res.grade_level < 10.0);

        let empty = evaluate_count_note("count\n", 1);
        assert_eq!(
            empty,
            CountResult {
                items: 0,
                lines: 0,
                words: 0,
                characters: 0,
                reading_ease: 0.0,
                grade_level: 0.0,
            }
        );
    }

    #[test]
    fn syllable_counter_estimates_english_words() {
        assert_eq!(count_syllables("cat"), 1);
        assert_eq!(count_syllables("table"), 2);
        assert_eq!(count_syllables("simple"), 2);
        assert_eq!(count_syllables("computer"), 3);
        assert_eq!(count_syllables("university"), 5);
    }
}
