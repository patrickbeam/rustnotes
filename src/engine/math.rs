use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::OnceLock;

use crate::domain::settings::Settings;
use crate::engine::keyword::parse_header;

#[derive(Clone, Debug)]
pub struct MathContext {
    pub significant_digits: u8,
    pub thousands_separator: bool,
    pub ans_keyword: String,
    pub primary_currency_symbol: String,
    pub primary_currency: String,
    pub secondary_currency: String,
    pub currency_rates: BTreeMap<String, f64>,
    pub custom_rates: BTreeMap<String, f64>,
}

impl Default for MathContext {
    fn default() -> Self {
        Self::from_settings(&Settings::default(), &BTreeMap::new())
    }
}

impl MathContext {
    pub fn from_settings(settings: &Settings, fetched_rates: &BTreeMap<String, f64>) -> Self {
        let mut currency_rates = default_currency_rates();

        for (code, &rate) in fetched_rates {
            if rate.is_finite() && rate > 0.0 {
                let norm = code.trim().to_ascii_uppercase();
                if !norm.is_empty() {
                    currency_rates.insert(norm, rate);
                }
            }
        }

        let mut custom_rates = BTreeMap::new();
        for (code, &rate) in &settings.math_custom_rates {
            if rate.is_finite() && rate > 0.0 {
                let norm = code.trim().to_ascii_uppercase();
                if !norm.is_empty() {
                    custom_rates.insert(norm.clone(), rate);
                    currency_rates.insert(norm, rate);
                }
            }
        }

        let ans_keyword = {
            let trimmed = settings.math_ans_keyword.trim();
            if trimmed.is_empty() {
                "ans".to_string()
            } else {
                trimmed.to_string()
            }
        };

        let primary_currency_symbol = {
            let trimmed = settings.math_primary_currency_symbol.trim();
            if trimmed.is_empty() {
                "$".to_string()
            } else {
                trimmed.to_string()
            }
        };

        let primary_currency = {
            let norm = settings.math_primary_currency.trim().to_ascii_uppercase();
            if norm.is_empty() {
                "USD".to_string()
            } else {
                norm
            }
        };

        let secondary_currency = {
            let norm = settings.math_secondary_currency.trim().to_ascii_uppercase();
            if norm.is_empty() {
                "EUR".to_string()
            } else {
                norm
            }
        };

        Self {
            significant_digits: settings.clamped_math_significant_digits(),
            thousands_separator: settings.math_thousands_separator,
            ans_keyword,
            primary_currency_symbol,
            primary_currency,
            secondary_currency,
            currency_rates,
            custom_rates,
        }
    }

    pub fn lookup_rate(&self, code: &str) -> Option<f64> {
        let upper = code.trim().to_ascii_uppercase();
        if let Some(&rate) = self.custom_rates.get(&upper) {
            if rate.is_finite() && rate > 0.0 {
                return Some(rate);
            }
        }
        self.currency_rates
            .get(&upper)
            .copied()
            .filter(|r| r.is_finite() && *r > 0.0)
    }
}

pub fn default_currency_rates() -> BTreeMap<String, f64> {
    let entries: &[(&str, f64)] = &[
        // Major fiat (units per 1 USD)
        ("USD", 1.0),
        ("EUR", 0.92),
        ("GBP", 0.79),
        ("JPY", 155.0),
        ("CAD", 1.38),
        ("AUD", 1.53),
        ("CHF", 0.88),
        ("CNY", 7.25),
        ("CNH", 7.25),
        ("HKD", 7.80),
        ("SGD", 1.34),
        ("KRW", 1380.0),
        ("INR", 84.0),
        ("MXN", 19.5),
        ("BRL", 5.70),
        ("SEK", 10.6),
        ("NOK", 10.9),
        ("DKK", 6.86),
        ("NZD", 1.67),
        ("ZAR", 18.0),
        ("TRY", 34.2),
        ("RUB", 96.0),
        ("PLN", 4.00),
        ("CZK", 23.3),
        ("THB", 33.8),
        ("VND", 25300.0),
        ("PHP", 58.0),
        ("IDR", 15700.0),
        ("MYR", 4.35),
        ("TWD", 32.1),
        ("NTD", 32.1),
        ("ILS", 3.72),
        ("AED", 3.6725),
        ("SAR", 3.75),
        ("ARS", 990.0),
        ("CLP", 950.0),
        ("COP", 4300.0),
        ("PEN", 3.76),
        ("UAH", 41.3),
        ("NGN", 1650.0),
        // Additional fiat covering all supported currency symbols
        ("PYG", 7800.0),
        ("GHS", 16.0),
        ("CRC", 515.0),
        ("LAK", 22000.0),
        ("GEL", 2.72),
        ("KZT", 490.0),
        ("HUF", 372.0),
        ("RON", 4.58),
        ("BGN", 1.80),
        ("ISK", 138.0),
        ("PKR", 278.0),
        ("EGP", 49.0),
        // Crypto (units per 1 USD)
        ("BTC", 1.0 / 90_000.0),
        ("ETH", 1.0 / 3_200.0),
        ("SOL", 1.0 / 180.0),
        ("DOGE", 1.0 / 0.25),
        ("ADA", 1.0 / 0.65),
        ("AVAX", 1.0 / 30.0),
        ("DOT", 1.0 / 5.5),
        ("LINK", 1.0 / 15.0),
        ("LTC", 1.0 / 85.0),
        ("XRP", 1.0 / 1.1),
        ("BNB", 1.0 / 600.0),
        ("DAI", 1.0),
        ("USDC", 1.0),
        ("USDT", 1.0),
    ];

    entries
        .iter()
        .map(|&(code, rate)| (code.to_string(), rate))
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct MathLineResult {
    pub line_index: usize,
    pub value: f64,
    pub formatted: String,
    pub unit_or_currency: Option<String>,
    pub is_total: bool,
    pub is_variable_assignment: bool,
    pub variable_name: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct MathEvaluation {
    pub line_results: BTreeMap<usize, MathLineResult>,
    pub variables: BTreeMap<String, f64>,
    pub variable_order: Vec<String>,
}

pub fn format_number(value: f64, significant_digits: u8, thousands_separator: bool) -> String {
    if !value.is_finite() {
        return value.to_string();
    }

    let digits = significant_digits.min(7) as usize;
    let raw = format!("{value:.digits$}");

    let (is_neg, unsigned) = match raw.strip_prefix('-') {
        Some(rest) => {
            let is_zero = rest.chars().all(|c| c == '0' || c == '.');
            (!is_zero, rest)
        }
        None => (false, raw.as_str()),
    };

    let (int_part, frac_part) = match unsigned.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (unsigned, None),
    };

    let formatted_int = if thousands_separator && int_part.len() > 3 {
        let mut out = String::with_capacity(int_part.len() + int_part.len() / 3);
        let rem = int_part.len() % 3;
        for (idx, ch) in int_part.chars().enumerate() {
            if idx > 0 && (idx == rem || (idx > rem && (idx - rem) % 3 == 0)) {
                out.push(',');
            }
            out.push(ch);
        }
        out
    } else {
        int_part.to_string()
    };

    let mut result = String::with_capacity(
        formatted_int.len() + frac_part.map_or(0, |f| f.len() + 1) + usize::from(is_neg),
    );
    if is_neg {
        result.push('-');
    }
    result.push_str(&formatted_int);
    if let Some(frac) = frac_part {
        result.push('.');
        result.push_str(frac);
    }
    result
}

pub fn parse_locale_number(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }

    if s.contains('e') || s.contains('E') {
        if !s.contains(',') {
            return s.parse::<f64>().ok().filter(|v| v.is_finite());
        }
        return None;
    }

    let has_dot = s.contains('.');
    let has_comma = s.contains(',');

    if !has_dot && !has_comma {
        return s.parse::<f64>().ok().filter(|v| v.is_finite());
    }
    if has_dot && !has_comma {
        let first_dot = s.find('.').unwrap();
        if !s[first_dot + 1..].contains('.') {
            return s.parse::<f64>().ok().filter(|v| v.is_finite());
        }
    }

    let normalized = match (has_dot, has_comma) {
        (false, false) => unreachable!(),
        (true, true) => {
            let last_dot = s.rfind('.')?;
            let last_comma = s.rfind(',')?;
            if last_dot > last_comma {
                // US format: 1,234.56
                let int_part = &s[..last_dot];
                let frac_part = &s[last_dot + 1..];
                if frac_part.contains('.') || frac_part.contains(',') || int_part.contains('.') {
                    return None;
                }
                format!("{}.{}", int_part.replace(',', ""), frac_part)
            } else {
                // European format: 1.234,56
                let int_part = &s[..last_comma];
                let frac_part = &s[last_comma + 1..];
                if frac_part.contains('.') || frac_part.contains(',') || int_part.contains(',') {
                    return None;
                }
                format!("{}.{}", int_part.replace('.', ""), frac_part)
            }
        }
        (false, true) => {
            let parts: Vec<&str> = s.split(',').collect();
            if parts.len() == 2 {
                let lhs = parts[0];
                let rhs = parts[1];
                if rhs.is_empty() {
                    return None;
                }
                let lhs_digits = lhs.strip_prefix('-').or_else(|| lhs.strip_prefix('+')).unwrap_or(lhs);
                if rhs.len() == 3
                    && !lhs_digits.is_empty()
                    && lhs_digits.len() <= 3
                    && lhs_digits != "0"
                {
                    // US thousands separator: 1,200 or 12,500
                    format!("{lhs}{rhs}")
                } else {
                    // European decimal: 3,14 or 0,125 or 1234,567
                    format!("{lhs}.{rhs}")
                }
            } else {
                // Multiple commas: must be valid 3-digit grouping (e.g., 1,000,000)
                let first_digits = parts[0]
                    .strip_prefix('-')
                    .or_else(|| parts[0].strip_prefix('+'))
                    .unwrap_or(parts[0]);
                if first_digits.is_empty()
                    || first_digits.len() > 3
                    || parts[1..].iter().any(|p| p.len() != 3)
                {
                    return None;
                }
                s.replace(',', "")
            }
        }
        (true, false) => {
            let parts: Vec<&str> = s.split('.').collect();
            if parts.len() == 2 {
                s.to_string()
            } else {
                // Multiple dots: EU thousands separator (e.g., 1.000.000)
                let first_digits = parts[0]
                    .strip_prefix('-')
                    .or_else(|| parts[0].strip_prefix('+'))
                    .unwrap_or(parts[0]);
                if first_digits.is_empty()
                    || first_digits.len() > 3
                    || parts[1..].iter().any(|p| p.len() != 3)
                {
                    return None;
                }
                s.replace('.', "")
            }
        }
    };

    normalized.parse::<f64>().ok().filter(|v| v.is_finite())
}

pub fn evaluate_math_note(content: &str, ctx: &MathContext) -> MathEvaluation {
    let header = parse_header(content, &Settings::default());
    evaluate_math_note_with_start(content, header.body_start_line, ctx)
}

#[derive(Default)]
pub(crate) struct VarLookup {
    single_word: HashMap<String, f64>,
    multi_word: Vec<(String, f64)>,
}

impl VarLookup {
    pub(crate) fn insert(&mut self, name: &str, value: f64) {
        if !name.is_empty() && name.chars().all(is_word_char) {
            self.single_word.insert(name.to_lowercase(), value);
        } else {
            if let Some(entry) = self
                .multi_word
                .iter_mut()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
            {
                entry.1 = value;
            } else {
                self.multi_word.push((name.to_owned(), value));
                self.multi_word
                    .sort_by_key(|b| std::cmp::Reverse(b.0.len()));
            }
        }
    }

    fn from_map(vars: &BTreeMap<String, f64>) -> Self {
        let mut lookup = Self::default();
        for (k, &v) in vars {
            lookup.insert(k, v);
        }
        lookup
    }

    fn is_empty(&self) -> bool {
        self.single_word.is_empty() && self.multi_word.is_empty()
    }

    fn get_single_word_ci(&self, word: &str) -> Option<f64> {
        if self.single_word.is_empty() {
            return None;
        }
        if word.is_ascii() && word.len() <= 64 {
            let mut buf = [0u8; 64];
            for (dst, &src) in buf.iter_mut().zip(word.as_bytes()) {
                *dst = src.to_ascii_lowercase();
            }
            let key = std::str::from_utf8(&buf[..word.len()]).ok()?;
            return self.single_word.get(key).copied();
        }
        let lower = word.to_lowercase();
        self.single_word.get(&lower).copied()
    }

    fn contains_ci(&self, name: &str) -> bool {
        if !name.is_empty() && name.chars().all(is_word_char) {
            self.get_single_word_ci(name).is_some()
        } else {
            self.multi_word
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case(name))
        }
    }
}

pub fn evaluate_math_note_with_start(
    content: &str,
    body_start_line: usize,
    ctx: &MathContext,
) -> MathEvaluation {
    let mut eval = MathEvaluation::default();
    let mut var_lookup = VarLookup::default();
    let mut canonical_names: HashMap<String, String> = HashMap::new();
    let mut last_ans: Option<f64> = None;
    let mut running_total = 0.0_f64;

    for (line_index, line) in content.lines().enumerate() {
        if line_index < body_start_line {
            continue;
        }

        if let Some(res) = evaluate_single_line_with_lookup(
            line_index,
            line,
            &var_lookup,
            last_ans,
            running_total,
            ctx,
        ) {
            last_ans = Some(res.value);
            if !res.is_total {
                running_total += res.value;
            }
            if let Some(ref var_name) = res.variable_name {
                let lower = var_name.to_ascii_lowercase();
                if let Some(existing) = canonical_names.get(&lower) {
                    eval.variables.insert(existing.clone(), res.value);
                } else {
                    canonical_names.insert(lower, var_name.clone());
                    eval.variables.insert(var_name.clone(), res.value);
                    eval.variable_order.push(var_name.clone());
                }
                var_lookup.insert(var_name, res.value);
            }
            eval.line_results.insert(line_index, res);
        }
    }

    eval
}

pub fn evaluate_single_line(
    line_index: usize,
    line: &str,
    vars: &BTreeMap<String, f64>,
    last_ans: Option<f64>,
    running_total: f64,
    ctx: &MathContext,
) -> Option<MathLineResult> {
    let lookup = VarLookup::from_map(vars);
    evaluate_single_line_with_lookup(line_index, line, &lookup, last_ans, running_total, ctx)
}

pub(crate) fn evaluate_single_line_with_lookup(
    line_index: usize,
    line: &str,
    vars: &VarLookup,
    last_ans: Option<f64>,
    running_total: f64,
    ctx: &MathContext,
) -> Option<MathLineResult> {
    let trimmed_start = line.trim_start();
    if trimmed_start.is_empty() || trimmed_start.starts_with("//") {
        return None;
    }

    let trimmed = trimmed_start.trim_end();
    let (var_name, raw_expr, has_trailing_eq) = if let Some((name, rhs)) = split_variable_assignment(trimmed) {
        let (expr_part, has_eq) = match rhs.strip_suffix('=') {
            Some(stripped) => (stripped.trim(), true),
            None => (rhs.trim(), false),
        };
        (Some(name.to_string()), expr_part, has_eq)
    } else if let Some(stripped) = trimmed.strip_suffix('=') {
        (None, stripped.trim(), true)
    } else {
        return None;
    };

    if raw_expr.is_empty() || raw_expr.contains('=') {
        return None;
    }

    if has_trailing_eq && raw_expr.eq_ignore_ascii_case("total") {
        let formatted = format_number(running_total, ctx.significant_digits, ctx.thousands_separator);
        return Some(MathLineResult {
            line_index,
            value: running_total,
            formatted,
            unit_or_currency: None,
            is_total: true,
            is_variable_assignment: var_name.is_some(),
            variable_name: var_name,
        });
    }

    // 1. Try explicit conversion (`... to ...` or `... in ...`)
    if let Some((converted, unit_label)) = try_explicit_conversion(raw_expr, vars, last_ans, ctx) {
        let formatted = format!(
            "{} {}",
            format_number(converted, ctx.significant_digits, ctx.thousands_separator),
            unit_label
        );
        return Some(MathLineResult {
            line_index,
            value: converted,
            formatted,
            unit_or_currency: Some(unit_label),
            is_total: false,
            is_variable_assignment: var_name.is_some(),
            variable_name: var_name,
        });
    }

    // 2. Try implicit single-currency conversion (e.g. `$10 =` -> primary to secondary)
    if has_trailing_eq {
        if let Some((converted, dst_code)) = try_implicit_currency_conversion(raw_expr, vars, last_ans, ctx) {
            let formatted = format!(
                "{} {}",
                format_number(converted, ctx.significant_digits, ctx.thousands_separator),
                dst_code
            );
            return Some(MathLineResult {
                line_index,
                value: converted,
                formatted,
                unit_or_currency: Some(dst_code),
                is_total: false,
                is_variable_assignment: var_name.is_some(),
                variable_name: var_name,
            });
        }
    }

    // 3. Standard arithmetic / percentage / prose-stripped expression
    let substituted = substitute_variables(raw_expr, vars, last_ans, &ctx.ans_keyword);
    let value = evaluate_expression(&substituted)?;
    let clean_value = if value == 0.0 { 0.0 } else { value };
    let formatted = format_number(clean_value, ctx.significant_digits, ctx.thousands_separator);

    Some(MathLineResult {
        line_index,
        value: clean_value,
        formatted,
        unit_or_currency: None,
        is_total: false,
        is_variable_assignment: var_name.is_some(),
        variable_name: var_name,
    })
}

pub fn autocomplete_variables(prefix: &str, eval: &MathEvaluation) -> Vec<(String, f64)> {
    let trimmed = prefix.trim();
    if trimmed.chars().count() < 3 {
        return Vec::new();
    }
    let needle = trimmed.to_ascii_lowercase();

    if !eval.variable_order.is_empty() {
        eval.variable_order
            .iter()
            .filter(|name| name.to_ascii_lowercase().starts_with(&needle))
            .filter_map(|name| eval.variables.get(name).map(|&val| (name.clone(), val)))
            .collect()
    } else {
        eval.variables
            .iter()
            .filter(|(name, _)| name.to_ascii_lowercase().starts_with(&needle))
            .map(|(name, &val)| (name.clone(), val))
            .collect()
    }
}

fn split_variable_assignment(line: &str) -> Option<(&str, &str)> {
    let (before, after) = line.split_once(':')?;
    if after.starts_with("//") {
        return None;
    }

    let name = before.trim();
    if name.is_empty() || name.contains('=') {
        return None;
    }
    if !name.chars().any(|c| c.is_ascii_alphabetic()) {
        return None;
    }

    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "http" | "https" | "ftp" | "ftps" | "mailto" | "file"
    ) {
        return None;
    }

    Some((name, after.trim()))
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn substitute_variables<'a>(
    expr: &'a str,
    vars: &VarLookup,
    last_ans: Option<f64>,
    ans_keyword: &str,
) -> Cow<'a, str> {
    let ans_kw = ans_keyword.trim();
    let ans_val_if_unused = if !ans_kw.is_empty() && !vars.contains_ci(ans_kw) {
        last_ans
    } else {
        None
    };

    if vars.is_empty() && ans_val_if_unused.is_none() {
        return Cow::Borrowed(expr);
    }

    let ans_is_single_word =
        ans_val_if_unused.is_some() && ans_kw.chars().all(is_word_char);

    if vars.multi_word.is_empty()
        && (ans_val_if_unused.is_none() || ans_is_single_word)
        && !expr
            .bytes()
            .any(|b| b.is_ascii_alphabetic() || b == b'_' || !b.is_ascii())
    {
        return Cow::Borrowed(expr);
    }

    let mut out: Option<String> = None;
    let mut copied_up_to = 0usize;
    let mut idx = 0usize;
    let mut prev_is_word = false;

    while idx < expr.len() {
        if !prev_is_word {
            let slice = &expr[idx..];
            let mut best_multi: Option<(usize, f64)> = None;

            if !vars.multi_word.is_empty() {
                for (name, val) in &vars.multi_word {
                    if let Some(byte_len) = match_case_insensitive_prefix(slice, name) {
                        let next_idx = idx + byte_len;
                        let next_is_word =
                            expr[next_idx..].chars().next().is_some_and(is_word_char);
                        if !next_is_word {
                            best_multi = Some((byte_len, *val));
                            break;
                        }
                    }
                }
            }

            if let Some(ans_val) = ans_val_if_unused {
                if !ans_is_single_word {
                    if let Some(byte_len) = match_case_insensitive_prefix(slice, ans_kw) {
                        let next_idx = idx + byte_len;
                        let next_is_word =
                            expr[next_idx..].chars().next().is_some_and(is_word_char);
                        if !next_is_word
                            && best_multi.is_none_or(|(b_len, _)| byte_len > b_len)
                        {
                            best_multi = Some((byte_len, ans_val));
                        }
                    }
                }
            }

            if let Some((byte_len, val)) = best_multi {
                let next_idx = idx + byte_len;
                let buf = out.get_or_insert_with(|| String::with_capacity(expr.len() + 16));
                buf.push_str(&expr[copied_up_to..idx]);
                let clean = if val == 0.0 { 0.0 } else { val };
                if clean < 0.0 {
                    let _ = write!(buf, "({clean})");
                } else {
                    let _ = write!(buf, "{clean}");
                }
                copied_up_to = next_idx;
                prev_is_word = expr[idx..next_idx]
                    .chars()
                    .next_back()
                    .is_some_and(is_word_char);
                idx = next_idx;
                continue;
            }

            let first_ch = slice.chars().next().unwrap();
            if is_word_char(first_ch) {
                let mut word_end = idx + first_ch.len_utf8();
                for (rel, c) in expr[word_end..].char_indices() {
                    if is_word_char(c) {
                        word_end = idx + first_ch.len_utf8() + rel + c.len_utf8();
                    } else {
                        break;
                    }
                }
                let word = &expr[idx..word_end];
                let matched_val = vars.get_single_word_ci(word).or_else(|| {
                    let ans_val = ans_val_if_unused?;
                    if !ans_is_single_word {
                        return None;
                    }
                    let eq = if word.is_ascii() && ans_kw.is_ascii() {
                        word.eq_ignore_ascii_case(ans_kw)
                    } else {
                        word.to_lowercase() == ans_kw.to_lowercase()
                    };
                    eq.then_some(ans_val)
                });
                if let Some(val) = matched_val {
                    let buf = out.get_or_insert_with(|| String::with_capacity(expr.len() + 16));
                    buf.push_str(&expr[copied_up_to..idx]);
                    let clean = if val == 0.0 { 0.0 } else { val };
                    if clean < 0.0 {
                        let _ = write!(buf, "({clean})");
                    } else {
                        let _ = write!(buf, "{clean}");
                    }
                    copied_up_to = word_end;
                }
                prev_is_word = true;
                idx = word_end;
                continue;
            }
        }

        let ch = expr[idx..].chars().next().unwrap();
        prev_is_word = is_word_char(ch);
        idx += ch.len_utf8();
    }

    match out {
        Some(mut buf) => {
            buf.push_str(&expr[copied_up_to..]);
            Cow::Owned(buf)
        }
        None => Cow::Borrowed(expr),
    }
}

fn match_case_insensitive_prefix(haystack: &str, needle: &str) -> Option<usize> {
    let mut h_chars = haystack.char_indices();
    for n_ch in needle.chars() {
        let (_, h_ch) = h_chars.next()?;
        if n_ch.is_ascii() && h_ch.is_ascii() {
            if !n_ch.eq_ignore_ascii_case(&h_ch) {
                return None;
            }
        } else if h_ch.to_lowercase().ne(n_ch.to_lowercase()) {
            return None;
        }
    }
    let end = match h_chars.next() {
        Some((idx, _)) => idx,
        None => haystack.len(),
    };
    Some(end)
}

pub(crate) fn is_currency_symbol_char(ch: char) -> bool {
    matches!(
        ch,
        '$' | '€'
            | '£'
            | '¥'
            | '₹'
            | '₽'
            | '₩'
            | '₺'
            | '₫'
            | '฿'
            | '₴'
            | '₦'
            | '₲'
            | '₵'
            | '₡'
            | '₭'
            | '₾'
            | '₱'
            | '₪'
            | '₸'
    )
}

fn currency_symbol_to_code(sym: &str, ctx: &MathContext) -> Option<String> {
    let trimmed = sym.trim();
    if !ctx.primary_currency_symbol.is_empty() && trimmed == ctx.primary_currency_symbol {
        return Some(ctx.primary_currency.clone());
    }
    let code = match trimmed {
        "$" => "USD",
        "€" => "EUR",
        "£" => "GBP",
        "¥" => "JPY",
        "₹" => "INR",
        "₽" => "RUB",
        "₩" => "KRW",
        "₺" => "TRY",
        "₫" => "VND",
        "฿" => "THB",
        "₴" => "UAH",
        "₦" => "NGN",
        "₲" => "PYG",
        "₵" => "GHS",
        "₡" => "CRC",
        "₭" => "LAK",
        "₾" => "GEL",
        "₱" => "PHP",
        "₪" => "ILS",
        "₸" => "KZT",
        _ => return None,
    };
    Some(code.to_string())
}

fn resolve_currency_token(token: &str, ctx: &MathContext) -> Option<String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(code) = currency_symbol_to_code(trimmed, ctx) {
        if ctx.lookup_rate(&code).is_some() {
            return Some(code);
        }
    }
    let upper = trimmed.to_ascii_uppercase();
    if ctx.lookup_rate(&upper).is_some() {
        return Some(upper);
    }
    None
}

fn convert_currency(amount: f64, src: &str, dst: &str, ctx: &MathContext) -> Option<f64> {
    let src_rate = ctx.lookup_rate(src)?;
    let dst_rate = ctx.lookup_rate(dst)?;
    let result = (amount / src_rate) * dst_rate;
    result.is_finite().then_some(result)
}

fn extract_leading_currency_symbol<'a>(s: &'a str, ctx: &MathContext) -> Option<(String, &'a str, bool)> {
    let trimmed = s.trim();
    let (negative, rest) = if let Some(after_minus) = trimmed.strip_prefix('-').or_else(|| trimmed.strip_prefix('−')) {
        (true, after_minus.trim_start())
    } else {
        (false, trimmed)
    };

    if !ctx.primary_currency_symbol.is_empty() {
        if let Some(after_sym) = rest.strip_prefix(&ctx.primary_currency_symbol) {
            return Some((ctx.primary_currency.clone(), after_sym.trim(), negative));
        }
    }

    let first_ch = rest.chars().next()?;
    if is_currency_symbol_char(first_ch) {
        let mut buf = [0u8; 4];
        let sym_str = first_ch.encode_utf8(&mut buf);
        let code = currency_symbol_to_code(sym_str, ctx)?;
        return Some((code, rest[first_ch.len_utf8()..].trim(), negative));
    }

    None
}

fn extract_trailing_currency_symbol<'a>(s: &'a str, ctx: &MathContext) -> Option<(String, &'a str)> {
    let trimmed = s.trim();
    if !ctx.primary_currency_symbol.is_empty() {
        if let Some(before_sym) = trimmed.strip_suffix(&ctx.primary_currency_symbol) {
            if !before_sym.trim().is_empty() {
                return Some((ctx.primary_currency.clone(), before_sym.trim()));
            }
        }
    }
    let last_ch = trimmed.chars().next_back()?;
    if is_currency_symbol_char(last_ch) {
        let mut buf = [0u8; 4];
        let sym_str = last_ch.encode_utf8(&mut buf);
        let code = currency_symbol_to_code(sym_str, ctx)?;
        let before = trimmed[..trimmed.len() - last_ch.len_utf8()].trim();
        if !before.is_empty() {
            return Some((code, before));
        }
    }
    None
}

fn try_implicit_currency_conversion(
    raw_expr: &str,
    vars: &VarLookup,
    last_ans: Option<f64>,
    ctx: &MathContext,
) -> Option<(f64, String)> {
    let trimmed = raw_expr.trim();
    let (src_code, inner, negative) = if let Some((code, rest, neg)) = extract_leading_currency_symbol(trimmed, ctx) {
        (code, rest, neg)
    } else if let Some((code, rest)) = extract_trailing_currency_symbol(trimmed, ctx) {
        (code, rest, false)
    } else {
        return None;
    };

    if inner.is_empty() {
        return None;
    }

    // Must be a single currency amount (no binary arithmetic operators or other currency symbols).
    let has_binary_ops = inner.chars().any(|c| {
        matches!(c, '+' | '*' | '×' | '/' | '÷' | '^' | '%' | '(' | ')' | '!')
            || is_currency_symbol_char(c)
    }) || inner.chars().skip(1).any(|c| c == '-' || c == '−');

    if has_binary_ops {
        return None;
    }

    let substituted = substitute_variables(inner, vars, last_ans, &ctx.ans_keyword);
    let mut amount = parse_locale_number(substituted.trim())
        .or_else(|| evaluate_expression(&substituted))?;
    if negative {
        amount = -amount;
    }

    let dst_code = if src_code.eq_ignore_ascii_case(&ctx.primary_currency) {
        ctx.secondary_currency.clone()
    } else {
        ctx.primary_currency.clone()
    };

    let converted = convert_currency(amount, &src_code, &dst_code, ctx)?;
    Some((converted, dst_code))
}

fn find_conversion_splits(expr: &str) -> Vec<(&str, &str)> {
    let bytes = expr.as_bytes();
    if bytes.len() <= 4 {
        return Vec::new();
    }
    let mut splits = Vec::new();
    for sep in [b"to", b"in"] {
        let mut i = bytes.len() - 2;
        while i > 0 {
            if bytes[i].eq_ignore_ascii_case(&sep[0])
                && bytes[i + 1].eq_ignore_ascii_case(&sep[1])
                && expr.is_char_boundary(i)
                && expr.is_char_boundary(i + 2)
            {
                let prev_ws = if bytes[i - 1].is_ascii() {
                    bytes[i - 1].is_ascii_whitespace()
                } else {
                    expr[..i].chars().next_back().is_some_and(char::is_whitespace)
                };
                let next_ws = if i + 2 < bytes.len() && bytes[i + 2].is_ascii() {
                    bytes[i + 2].is_ascii_whitespace()
                } else {
                    expr[i + 2..].chars().next().is_some_and(char::is_whitespace)
                };
                if prev_ws && next_ws {
                    let lhs = expr[..i].trim();
                    let rhs = expr[i + 2..].trim();
                    if !lhs.is_empty() && !rhs.is_empty() {
                        splits.push((lhs, rhs));
                    }
                }
            }
            i -= 1;
        }
    }
    splits
}

fn try_explicit_conversion(
    raw_expr: &str,
    vars: &VarLookup,
    last_ans: Option<f64>,
    ctx: &MathContext,
) -> Option<(f64, String)> {
    for (lhs, rhs) in find_conversion_splits(raw_expr) {
        // 1. Currency conversion
        if let Some(dst_code) = resolve_currency_token(rhs, ctx) {
            if let Some((src_code, amount_expr)) = split_lhs_currency(lhs, ctx) {
                let substituted = substitute_variables(amount_expr, vars, last_ans, &ctx.ans_keyword);
                if let Some(amount) = evaluate_expression(&substituted) {
                    if let Some(converted) = convert_currency(amount, &src_code, &dst_code, ctx) {
                        return Some((converted, dst_code));
                    }
                }
            }
        }

        // 2. Measurement conversion
        if let Some(dst_unit) = lookup_unit(rhs) {
            if let Some((src_unit, amount_expr)) = split_lhs_unit(lhs, dst_unit.category) {
                let substituted = substitute_variables(amount_expr, vars, last_ans, &ctx.ans_keyword);
                if let Some(amount) = evaluate_expression(&substituted) {
                    if let Some(converted) = convert_unit(amount, src_unit, dst_unit) {
                        return Some((converted, dst_unit.label.to_string()));
                    }
                }
            }
        }
    }
    None
}

fn split_lhs_currency<'a>(lhs: &'a str, ctx: &MathContext) -> Option<(String, &'a str)> {
    let trimmed = lhs.trim();

    // Case A: Leading currency symbol (e.g. `$10`, `-$10`, `€50`, `$10 + $20`)
    if let Some((code, rest, negative)) = extract_leading_currency_symbol(trimmed, ctx) {
        if !rest.is_empty() && !negative {
            return Some((code, rest));
        }
        if negative && !rest.is_empty() {
            // Keep leading minus by passing trimmed string; expression lexer skips currency symbols.
            return Some((code, trimmed));
        }
    }

    // Case B: Trailing currency symbol (e.g. `100€`)
    if let Some((code, before)) = extract_trailing_currency_symbol(trimmed, ctx) {
        return Some((code, before));
    }

    // Case C: Trailing currency code (e.g. `100 USD`, `(10 + 5) EUR`, `100USD`)
    let mut split_at = trimmed.len();
    for (idx, ch) in trimmed.char_indices().rev() {
        if ch.is_ascii_alphabetic() {
            split_at = idx;
        } else {
            break;
        }
    }
    if split_at < trimmed.len() {
        let suffix = &trimmed[split_at..];
        let prefix = trimmed[..split_at].trim();
        if !prefix.is_empty() {
            if let Some(code) = resolve_currency_token(suffix, ctx) {
                return Some((code, prefix));
            }
        }
    }

    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnitCategory {
    Distance,
    Area,
    Volume,
    Mass,
    Temperature,
}

#[derive(Clone, Copy, Debug)]
enum TempScale {
    Celsius,
    Fahrenheit,
    Kelvin,
}

#[derive(Clone, Copy, Debug)]
struct UnitDef {
    category: UnitCategory,
    label: &'static str,
    to_base: f64,
    temp: Option<TempScale>,
}

fn unit_table() -> &'static [(&'static str, UnitDef)] {
    use UnitCategory::*;
    const TSUBO: f64 = 400.0 / 121.0;
    const TATAMI: f64 = 200.0 / 121.0;

    const TABLE: &[(&str, UnitDef)] = &[
        // --- Distance (base: meters) ---
        ("nm", UnitDef { category: Distance, label: "nm", to_base: 1e-9, temp: None }),
        ("nanometer", UnitDef { category: Distance, label: "nm", to_base: 1e-9, temp: None }),
        ("nanometers", UnitDef { category: Distance, label: "nm", to_base: 1e-9, temp: None }),
        ("nanometre", UnitDef { category: Distance, label: "nm", to_base: 1e-9, temp: None }),
        ("nanometres", UnitDef { category: Distance, label: "nm", to_base: 1e-9, temp: None }),
        ("um", UnitDef { category: Distance, label: "µm", to_base: 1e-6, temp: None }),
        ("µm", UnitDef { category: Distance, label: "µm", to_base: 1e-6, temp: None }),
        ("μm", UnitDef { category: Distance, label: "µm", to_base: 1e-6, temp: None }),
        ("micrometer", UnitDef { category: Distance, label: "µm", to_base: 1e-6, temp: None }),
        ("micrometers", UnitDef { category: Distance, label: "µm", to_base: 1e-6, temp: None }),
        ("micrometre", UnitDef { category: Distance, label: "µm", to_base: 1e-6, temp: None }),
        ("micrometres", UnitDef { category: Distance, label: "µm", to_base: 1e-6, temp: None }),
        ("micron", UnitDef { category: Distance, label: "µm", to_base: 1e-6, temp: None }),
        ("microns", UnitDef { category: Distance, label: "µm", to_base: 1e-6, temp: None }),
        ("mm", UnitDef { category: Distance, label: "mm", to_base: 0.001, temp: None }),
        ("millimeter", UnitDef { category: Distance, label: "mm", to_base: 0.001, temp: None }),
        ("millimeters", UnitDef { category: Distance, label: "mm", to_base: 0.001, temp: None }),
        ("millimetre", UnitDef { category: Distance, label: "mm", to_base: 0.001, temp: None }),
        ("millimetres", UnitDef { category: Distance, label: "mm", to_base: 0.001, temp: None }),
        ("cm", UnitDef { category: Distance, label: "cm", to_base: 0.01, temp: None }),
        ("centimeter", UnitDef { category: Distance, label: "cm", to_base: 0.01, temp: None }),
        ("centimeters", UnitDef { category: Distance, label: "cm", to_base: 0.01, temp: None }),
        ("centimetre", UnitDef { category: Distance, label: "cm", to_base: 0.01, temp: None }),
        ("centimetres", UnitDef { category: Distance, label: "cm", to_base: 0.01, temp: None }),
        ("dm", UnitDef { category: Distance, label: "dm", to_base: 0.1, temp: None }),
        ("decimeter", UnitDef { category: Distance, label: "dm", to_base: 0.1, temp: None }),
        ("decimeters", UnitDef { category: Distance, label: "dm", to_base: 0.1, temp: None }),
        ("decimetre", UnitDef { category: Distance, label: "dm", to_base: 0.1, temp: None }),
        ("decimetres", UnitDef { category: Distance, label: "dm", to_base: 0.1, temp: None }),
        ("m", UnitDef { category: Distance, label: "m", to_base: 1.0, temp: None }),
        ("meter", UnitDef { category: Distance, label: "m", to_base: 1.0, temp: None }),
        ("meters", UnitDef { category: Distance, label: "m", to_base: 1.0, temp: None }),
        ("metre", UnitDef { category: Distance, label: "m", to_base: 1.0, temp: None }),
        ("metres", UnitDef { category: Distance, label: "m", to_base: 1.0, temp: None }),
        ("dam", UnitDef { category: Distance, label: "dam", to_base: 10.0, temp: None }),
        ("decameter", UnitDef { category: Distance, label: "dam", to_base: 10.0, temp: None }),
        ("decameters", UnitDef { category: Distance, label: "dam", to_base: 10.0, temp: None }),
        ("hm", UnitDef { category: Distance, label: "hm", to_base: 100.0, temp: None }),
        ("hectometer", UnitDef { category: Distance, label: "hm", to_base: 100.0, temp: None }),
        ("hectometers", UnitDef { category: Distance, label: "hm", to_base: 100.0, temp: None }),
        ("km", UnitDef { category: Distance, label: "km", to_base: 1000.0, temp: None }),
        ("kilometer", UnitDef { category: Distance, label: "km", to_base: 1000.0, temp: None }),
        ("kilometers", UnitDef { category: Distance, label: "km", to_base: 1000.0, temp: None }),
        ("kilometre", UnitDef { category: Distance, label: "km", to_base: 1000.0, temp: None }),
        ("kilometres", UnitDef { category: Distance, label: "km", to_base: 1000.0, temp: None }),
        ("in", UnitDef { category: Distance, label: "in", to_base: 0.0254, temp: None }),
        ("inch", UnitDef { category: Distance, label: "in", to_base: 0.0254, temp: None }),
        ("inches", UnitDef { category: Distance, label: "in", to_base: 0.0254, temp: None }),
        ("\"", UnitDef { category: Distance, label: "in", to_base: 0.0254, temp: None }),
        ("ft", UnitDef { category: Distance, label: "ft", to_base: 0.3048, temp: None }),
        ("foot", UnitDef { category: Distance, label: "ft", to_base: 0.3048, temp: None }),
        ("feet", UnitDef { category: Distance, label: "ft", to_base: 0.3048, temp: None }),
        ("'", UnitDef { category: Distance, label: "ft", to_base: 0.3048, temp: None }),
        ("yd", UnitDef { category: Distance, label: "yd", to_base: 0.9144, temp: None }),
        ("yard", UnitDef { category: Distance, label: "yd", to_base: 0.9144, temp: None }),
        ("yards", UnitDef { category: Distance, label: "yd", to_base: 0.9144, temp: None }),
        ("mi", UnitDef { category: Distance, label: "mi", to_base: 1609.344, temp: None }),
        ("mile", UnitDef { category: Distance, label: "mi", to_base: 1609.344, temp: None }),
        ("miles", UnitDef { category: Distance, label: "mi", to_base: 1609.344, temp: None }),
        ("nmi", UnitDef { category: Distance, label: "nmi", to_base: 1852.0, temp: None }),
        ("nautical mile", UnitDef { category: Distance, label: "nmi", to_base: 1852.0, temp: None }),
        ("nautical miles", UnitDef { category: Distance, label: "nmi", to_base: 1852.0, temp: None }),
        ("fathom", UnitDef { category: Distance, label: "fathom", to_base: 1.8288, temp: None }),
        ("fathoms", UnitDef { category: Distance, label: "fathom", to_base: 1.8288, temp: None }),
        ("ftm", UnitDef { category: Distance, label: "fathom", to_base: 1.8288, temp: None }),
        ("furlong", UnitDef { category: Distance, label: "furlong", to_base: 201.168, temp: None }),
        ("furlongs", UnitDef { category: Distance, label: "furlong", to_base: 201.168, temp: None }),
        ("fur", UnitDef { category: Distance, label: "furlong", to_base: 201.168, temp: None }),
        ("chain", UnitDef { category: Distance, label: "ch", to_base: 20.1168, temp: None }),
        ("chains", UnitDef { category: Distance, label: "ch", to_base: 20.1168, temp: None }),
        ("ch", UnitDef { category: Distance, label: "ch", to_base: 20.1168, temp: None }),
        ("rod", UnitDef { category: Distance, label: "rod", to_base: 5.0292, temp: None }),
        ("rods", UnitDef { category: Distance, label: "rod", to_base: 5.0292, temp: None }),
        ("league", UnitDef { category: Distance, label: "league", to_base: 4828.032, temp: None }),
        ("leagues", UnitDef { category: Distance, label: "league", to_base: 4828.032, temp: None }),
        ("mil", UnitDef { category: Distance, label: "mil", to_base: 0.0000254, temp: None }),
        ("thou", UnitDef { category: Distance, label: "mil", to_base: 0.0000254, temp: None }),
        ("au", UnitDef { category: Distance, label: "AU", to_base: 149_597_870_700.0, temp: None }),
        ("astronomical unit", UnitDef { category: Distance, label: "AU", to_base: 149_597_870_700.0, temp: None }),
        ("astronomical units", UnitDef { category: Distance, label: "AU", to_base: 149_597_870_700.0, temp: None }),
        ("ly", UnitDef { category: Distance, label: "ly", to_base: 9_460_730_472_580_800.0, temp: None }),
        ("lightyear", UnitDef { category: Distance, label: "ly", to_base: 9_460_730_472_580_800.0, temp: None }),
        ("lightyears", UnitDef { category: Distance, label: "ly", to_base: 9_460_730_472_580_800.0, temp: None }),
        ("light year", UnitDef { category: Distance, label: "ly", to_base: 9_460_730_472_580_800.0, temp: None }),
        ("light years", UnitDef { category: Distance, label: "ly", to_base: 9_460_730_472_580_800.0, temp: None }),
        ("light-year", UnitDef { category: Distance, label: "ly", to_base: 9_460_730_472_580_800.0, temp: None }),
        ("light-years", UnitDef { category: Distance, label: "ly", to_base: 9_460_730_472_580_800.0, temp: None }),
        ("pc", UnitDef { category: Distance, label: "pc", to_base: 3.085677581491367e16, temp: None }),
        ("parsec", UnitDef { category: Distance, label: "pc", to_base: 3.085677581491367e16, temp: None }),
        ("parsecs", UnitDef { category: Distance, label: "pc", to_base: 3.085677581491367e16, temp: None }),

        // --- Area (base: square meters) ---
        ("sqmm", UnitDef { category: Area, label: "mm²", to_base: 1e-6, temp: None }),
        ("mm2", UnitDef { category: Area, label: "mm²", to_base: 1e-6, temp: None }),
        ("mm²", UnitDef { category: Area, label: "mm²", to_base: 1e-6, temp: None }),
        ("sq mm", UnitDef { category: Area, label: "mm²", to_base: 1e-6, temp: None }),
        ("square millimeter", UnitDef { category: Area, label: "mm²", to_base: 1e-6, temp: None }),
        ("square millimeters", UnitDef { category: Area, label: "mm²", to_base: 1e-6, temp: None }),
        ("sqcm", UnitDef { category: Area, label: "cm²", to_base: 1e-4, temp: None }),
        ("cm2", UnitDef { category: Area, label: "cm²", to_base: 1e-4, temp: None }),
        ("cm²", UnitDef { category: Area, label: "cm²", to_base: 1e-4, temp: None }),
        ("sq cm", UnitDef { category: Area, label: "cm²", to_base: 1e-4, temp: None }),
        ("square centimeter", UnitDef { category: Area, label: "cm²", to_base: 1e-4, temp: None }),
        ("square centimeters", UnitDef { category: Area, label: "cm²", to_base: 1e-4, temp: None }),
        ("sqm", UnitDef { category: Area, label: "m²", to_base: 1.0, temp: None }),
        ("m2", UnitDef { category: Area, label: "m²", to_base: 1.0, temp: None }),
        ("m²", UnitDef { category: Area, label: "m²", to_base: 1.0, temp: None }),
        ("sq m", UnitDef { category: Area, label: "m²", to_base: 1.0, temp: None }),
        ("square meter", UnitDef { category: Area, label: "m²", to_base: 1.0, temp: None }),
        ("square meters", UnitDef { category: Area, label: "m²", to_base: 1.0, temp: None }),
        ("square metre", UnitDef { category: Area, label: "m²", to_base: 1.0, temp: None }),
        ("square metres", UnitDef { category: Area, label: "m²", to_base: 1.0, temp: None }),
        ("are", UnitDef { category: Area, label: "are", to_base: 100.0, temp: None }),
        ("ares", UnitDef { category: Area, label: "are", to_base: 100.0, temp: None }),
        ("ha", UnitDef { category: Area, label: "ha", to_base: 10_000.0, temp: None }),
        ("hectare", UnitDef { category: Area, label: "ha", to_base: 10_000.0, temp: None }),
        ("hectares", UnitDef { category: Area, label: "ha", to_base: 10_000.0, temp: None }),
        ("sqkm", UnitDef { category: Area, label: "km²", to_base: 1_000_000.0, temp: None }),
        ("km2", UnitDef { category: Area, label: "km²", to_base: 1_000_000.0, temp: None }),
        ("km²", UnitDef { category: Area, label: "km²", to_base: 1_000_000.0, temp: None }),
        ("sq km", UnitDef { category: Area, label: "km²", to_base: 1_000_000.0, temp: None }),
        ("square kilometer", UnitDef { category: Area, label: "km²", to_base: 1_000_000.0, temp: None }),
        ("square kilometers", UnitDef { category: Area, label: "km²", to_base: 1_000_000.0, temp: None }),
        ("sqin", UnitDef { category: Area, label: "in²", to_base: 0.00064516, temp: None }),
        ("in2", UnitDef { category: Area, label: "in²", to_base: 0.00064516, temp: None }),
        ("in²", UnitDef { category: Area, label: "in²", to_base: 0.00064516, temp: None }),
        ("sq in", UnitDef { category: Area, label: "in²", to_base: 0.00064516, temp: None }),
        ("square inch", UnitDef { category: Area, label: "in²", to_base: 0.00064516, temp: None }),
        ("square inches", UnitDef { category: Area, label: "in²", to_base: 0.00064516, temp: None }),
        ("sqft", UnitDef { category: Area, label: "ft²", to_base: 0.09290304, temp: None }),
        ("ft2", UnitDef { category: Area, label: "ft²", to_base: 0.09290304, temp: None }),
        ("ft²", UnitDef { category: Area, label: "ft²", to_base: 0.09290304, temp: None }),
        ("sq ft", UnitDef { category: Area, label: "ft²", to_base: 0.09290304, temp: None }),
        ("square foot", UnitDef { category: Area, label: "ft²", to_base: 0.09290304, temp: None }),
        ("square feet", UnitDef { category: Area, label: "ft²", to_base: 0.09290304, temp: None }),
        ("sqyd", UnitDef { category: Area, label: "yd²", to_base: 0.83612736, temp: None }),
        ("yd2", UnitDef { category: Area, label: "yd²", to_base: 0.83612736, temp: None }),
        ("yd²", UnitDef { category: Area, label: "yd²", to_base: 0.83612736, temp: None }),
        ("sq yd", UnitDef { category: Area, label: "yd²", to_base: 0.83612736, temp: None }),
        ("square yard", UnitDef { category: Area, label: "yd²", to_base: 0.83612736, temp: None }),
        ("square yards", UnitDef { category: Area, label: "yd²", to_base: 0.83612736, temp: None }),
        ("sqmi", UnitDef { category: Area, label: "mi²", to_base: 2_589_988.110336, temp: None }),
        ("mi2", UnitDef { category: Area, label: "mi²", to_base: 2_589_988.110336, temp: None }),
        ("mi²", UnitDef { category: Area, label: "mi²", to_base: 2_589_988.110336, temp: None }),
        ("sq mi", UnitDef { category: Area, label: "mi²", to_base: 2_589_988.110336, temp: None }),
        ("square mile", UnitDef { category: Area, label: "mi²", to_base: 2_589_988.110336, temp: None }),
        ("square miles", UnitDef { category: Area, label: "mi²", to_base: 2_589_988.110336, temp: None }),
        ("acre", UnitDef { category: Area, label: "acre", to_base: 4046.8564224, temp: None }),
        ("acres", UnitDef { category: Area, label: "acre", to_base: 4046.8564224, temp: None }),
        ("ac", UnitDef { category: Area, label: "acre", to_base: 4046.8564224, temp: None }),
        ("rood", UnitDef { category: Area, label: "rood", to_base: 1011.7141056, temp: None }),
        ("roods", UnitDef { category: Area, label: "rood", to_base: 1011.7141056, temp: None }),
        ("section", UnitDef { category: Area, label: "section", to_base: 2_589_988.110336, temp: None }),
        ("sections", UnitDef { category: Area, label: "section", to_base: 2_589_988.110336, temp: None }),
        ("township", UnitDef { category: Area, label: "township", to_base: 93_239_571.972096, temp: None }),
        ("townships", UnitDef { category: Area, label: "township", to_base: 93_239_571.972096, temp: None }),
        ("tsubo", UnitDef { category: Area, label: "tsubo", to_base: TSUBO, temp: None }),
        ("坪", UnitDef { category: Area, label: "tsubo", to_base: TSUBO, temp: None }),
        ("つぼ", UnitDef { category: Area, label: "tsubo", to_base: TSUBO, temp: None }),
        ("pyeong", UnitDef { category: Area, label: "pyeong", to_base: TSUBO, temp: None }),
        ("평", UnitDef { category: Area, label: "pyeong", to_base: TSUBO, temp: None }),
        ("tatami", UnitDef { category: Area, label: "tatami", to_base: TATAMI, temp: None }),
        ("畳", UnitDef { category: Area, label: "tatami", to_base: TATAMI, temp: None }),

        // --- Volume (base: liters) ---
        ("ml", UnitDef { category: Volume, label: "mL", to_base: 0.001, temp: None }),
        ("milliliter", UnitDef { category: Volume, label: "mL", to_base: 0.001, temp: None }),
        ("milliliters", UnitDef { category: Volume, label: "mL", to_base: 0.001, temp: None }),
        ("millilitre", UnitDef { category: Volume, label: "mL", to_base: 0.001, temp: None }),
        ("millilitres", UnitDef { category: Volume, label: "mL", to_base: 0.001, temp: None }),
        ("cc", UnitDef { category: Volume, label: "mL", to_base: 0.001, temp: None }),
        ("cm3", UnitDef { category: Volume, label: "mL", to_base: 0.001, temp: None }),
        ("cm³", UnitDef { category: Volume, label: "mL", to_base: 0.001, temp: None }),
        ("cl", UnitDef { category: Volume, label: "cL", to_base: 0.01, temp: None }),
        ("centiliter", UnitDef { category: Volume, label: "cL", to_base: 0.01, temp: None }),
        ("centiliters", UnitDef { category: Volume, label: "cL", to_base: 0.01, temp: None }),
        ("dl", UnitDef { category: Volume, label: "dL", to_base: 0.1, temp: None }),
        ("deciliter", UnitDef { category: Volume, label: "dL", to_base: 0.1, temp: None }),
        ("deciliters", UnitDef { category: Volume, label: "dL", to_base: 0.1, temp: None }),
        ("l", UnitDef { category: Volume, label: "L", to_base: 1.0, temp: None }),
        ("liter", UnitDef { category: Volume, label: "L", to_base: 1.0, temp: None }),
        ("liters", UnitDef { category: Volume, label: "L", to_base: 1.0, temp: None }),
        ("litre", UnitDef { category: Volume, label: "L", to_base: 1.0, temp: None }),
        ("litres", UnitDef { category: Volume, label: "L", to_base: 1.0, temp: None }),
        ("dm3", UnitDef { category: Volume, label: "L", to_base: 1.0, temp: None }),
        ("dm³", UnitDef { category: Volume, label: "L", to_base: 1.0, temp: None }),
        ("hl", UnitDef { category: Volume, label: "hL", to_base: 100.0, temp: None }),
        ("hectoliter", UnitDef { category: Volume, label: "hL", to_base: 100.0, temp: None }),
        ("hectoliters", UnitDef { category: Volume, label: "hL", to_base: 100.0, temp: None }),
        ("kl", UnitDef { category: Volume, label: "m³", to_base: 1000.0, temp: None }),
        ("kiloliter", UnitDef { category: Volume, label: "m³", to_base: 1000.0, temp: None }),
        ("kiloliters", UnitDef { category: Volume, label: "m³", to_base: 1000.0, temp: None }),
        ("m3", UnitDef { category: Volume, label: "m³", to_base: 1000.0, temp: None }),
        ("m³", UnitDef { category: Volume, label: "m³", to_base: 1000.0, temp: None }),
        ("cbm", UnitDef { category: Volume, label: "m³", to_base: 1000.0, temp: None }),
        ("cubic meter", UnitDef { category: Volume, label: "m³", to_base: 1000.0, temp: None }),
        ("cubic meters", UnitDef { category: Volume, label: "m³", to_base: 1000.0, temp: None }),
        // US customary volume
        ("tsp", UnitDef { category: Volume, label: "tsp", to_base: 0.004_928_921_593_75, temp: None }),
        ("teaspoon", UnitDef { category: Volume, label: "tsp", to_base: 0.004_928_921_593_75, temp: None }),
        ("teaspoons", UnitDef { category: Volume, label: "tsp", to_base: 0.004_928_921_593_75, temp: None }),
        ("us tsp", UnitDef { category: Volume, label: "tsp", to_base: 0.004_928_921_593_75, temp: None }),
        ("us teaspoon", UnitDef { category: Volume, label: "tsp", to_base: 0.004_928_921_593_75, temp: None }),
        ("us teaspoons", UnitDef { category: Volume, label: "tsp", to_base: 0.004_928_921_593_75, temp: None }),
        ("tbsp", UnitDef { category: Volume, label: "tbsp", to_base: 0.014_786_764_781_25, temp: None }),
        ("tablespoon", UnitDef { category: Volume, label: "tbsp", to_base: 0.014_786_764_781_25, temp: None }),
        ("tablespoons", UnitDef { category: Volume, label: "tbsp", to_base: 0.014_786_764_781_25, temp: None }),
        ("us tbsp", UnitDef { category: Volume, label: "tbsp", to_base: 0.014_786_764_781_25, temp: None }),
        ("us tablespoon", UnitDef { category: Volume, label: "tbsp", to_base: 0.014_786_764_781_25, temp: None }),
        ("us tablespoons", UnitDef { category: Volume, label: "tbsp", to_base: 0.014_786_764_781_25, temp: None }),
        ("fl oz", UnitDef { category: Volume, label: "fl oz", to_base: 0.029_573_529_562_5, temp: None }),
        ("floz", UnitDef { category: Volume, label: "fl oz", to_base: 0.029_573_529_562_5, temp: None }),
        ("fluid ounce", UnitDef { category: Volume, label: "fl oz", to_base: 0.029_573_529_562_5, temp: None }),
        ("fluid ounces", UnitDef { category: Volume, label: "fl oz", to_base: 0.029_573_529_562_5, temp: None }),
        ("us fl oz", UnitDef { category: Volume, label: "fl oz", to_base: 0.029_573_529_562_5, temp: None }),
        ("us floz", UnitDef { category: Volume, label: "fl oz", to_base: 0.029_573_529_562_5, temp: None }),
        ("us fluid ounce", UnitDef { category: Volume, label: "fl oz", to_base: 0.029_573_529_562_5, temp: None }),
        ("us fluid ounces", UnitDef { category: Volume, label: "fl oz", to_base: 0.029_573_529_562_5, temp: None }),
        ("cup", UnitDef { category: Volume, label: "cup", to_base: 0.236_588_236_5, temp: None }),
        ("cups", UnitDef { category: Volume, label: "cup", to_base: 0.236_588_236_5, temp: None }),
        ("us cup", UnitDef { category: Volume, label: "cup", to_base: 0.236_588_236_5, temp: None }),
        ("us cups", UnitDef { category: Volume, label: "cup", to_base: 0.236_588_236_5, temp: None }),
        ("pt", UnitDef { category: Volume, label: "pt", to_base: 0.473_176_473, temp: None }),
        ("pint", UnitDef { category: Volume, label: "pt", to_base: 0.473_176_473, temp: None }),
        ("pints", UnitDef { category: Volume, label: "pt", to_base: 0.473_176_473, temp: None }),
        ("us pt", UnitDef { category: Volume, label: "pt", to_base: 0.473_176_473, temp: None }),
        ("us pint", UnitDef { category: Volume, label: "pt", to_base: 0.473_176_473, temp: None }),
        ("us pints", UnitDef { category: Volume, label: "pt", to_base: 0.473_176_473, temp: None }),
        ("qt", UnitDef { category: Volume, label: "qt", to_base: 0.946_352_946, temp: None }),
        ("quart", UnitDef { category: Volume, label: "qt", to_base: 0.946_352_946, temp: None }),
        ("quarts", UnitDef { category: Volume, label: "qt", to_base: 0.946_352_946, temp: None }),
        ("us qt", UnitDef { category: Volume, label: "qt", to_base: 0.946_352_946, temp: None }),
        ("us quart", UnitDef { category: Volume, label: "qt", to_base: 0.946_352_946, temp: None }),
        ("us quarts", UnitDef { category: Volume, label: "qt", to_base: 0.946_352_946, temp: None }),
        ("gal", UnitDef { category: Volume, label: "gal", to_base: 3.785_411_784, temp: None }),
        ("gallon", UnitDef { category: Volume, label: "gal", to_base: 3.785_411_784, temp: None }),
        ("gallons", UnitDef { category: Volume, label: "gal", to_base: 3.785_411_784, temp: None }),
        ("us gal", UnitDef { category: Volume, label: "gal", to_base: 3.785_411_784, temp: None }),
        ("us gallon", UnitDef { category: Volume, label: "gal", to_base: 3.785_411_784, temp: None }),
        ("us gallons", UnitDef { category: Volume, label: "gal", to_base: 3.785_411_784, temp: None }),
        ("bbl", UnitDef { category: Volume, label: "bbl", to_base: 158.987_294_928, temp: None }),
        ("barrel", UnitDef { category: Volume, label: "bbl", to_base: 158.987_294_928, temp: None }),
        ("barrels", UnitDef { category: Volume, label: "bbl", to_base: 158.987_294_928, temp: None }),
        ("in3", UnitDef { category: Volume, label: "in³", to_base: 0.016_387_064, temp: None }),
        ("in³", UnitDef { category: Volume, label: "in³", to_base: 0.016_387_064, temp: None }),
        ("cu in", UnitDef { category: Volume, label: "in³", to_base: 0.016_387_064, temp: None }),
        ("cubic inch", UnitDef { category: Volume, label: "in³", to_base: 0.016_387_064, temp: None }),
        ("cubic inches", UnitDef { category: Volume, label: "in³", to_base: 0.016_387_064, temp: None }),
        ("ft3", UnitDef { category: Volume, label: "ft³", to_base: 28.316_846_592, temp: None }),
        ("ft³", UnitDef { category: Volume, label: "ft³", to_base: 28.316_846_592, temp: None }),
        ("cu ft", UnitDef { category: Volume, label: "ft³", to_base: 28.316_846_592, temp: None }),
        ("cubic foot", UnitDef { category: Volume, label: "ft³", to_base: 28.316_846_592, temp: None }),
        ("cubic feet", UnitDef { category: Volume, label: "ft³", to_base: 28.316_846_592, temp: None }),
        ("yd3", UnitDef { category: Volume, label: "yd³", to_base: 764.554_857_984, temp: None }),
        ("yd³", UnitDef { category: Volume, label: "yd³", to_base: 764.554_857_984, temp: None }),
        ("cu yd", UnitDef { category: Volume, label: "yd³", to_base: 764.554_857_984, temp: None }),
        ("cubic yard", UnitDef { category: Volume, label: "yd³", to_base: 764.554_857_984, temp: None }),
        ("cubic yards", UnitDef { category: Volume, label: "yd³", to_base: 764.554_857_984, temp: None }),
        // UK Imperial volume
        ("uk tsp", UnitDef { category: Volume, label: "uk tsp", to_base: 0.005_919_388_020_833_333, temp: None }),
        ("imp tsp", UnitDef { category: Volume, label: "uk tsp", to_base: 0.005_919_388_020_833_333, temp: None }),
        ("imperial tsp", UnitDef { category: Volume, label: "uk tsp", to_base: 0.005_919_388_020_833_333, temp: None }),
        ("uk teaspoon", UnitDef { category: Volume, label: "uk tsp", to_base: 0.005_919_388_020_833_333, temp: None }),
        ("uk teaspoons", UnitDef { category: Volume, label: "uk tsp", to_base: 0.005_919_388_020_833_333, temp: None }),
        ("uk tbsp", UnitDef { category: Volume, label: "uk tbsp", to_base: 0.017_758_164_062_5, temp: None }),
        ("imp tbsp", UnitDef { category: Volume, label: "uk tbsp", to_base: 0.017_758_164_062_5, temp: None }),
        ("imperial tbsp", UnitDef { category: Volume, label: "uk tbsp", to_base: 0.017_758_164_062_5, temp: None }),
        ("uk tablespoon", UnitDef { category: Volume, label: "uk tbsp", to_base: 0.017_758_164_062_5, temp: None }),
        ("uk tablespoons", UnitDef { category: Volume, label: "uk tbsp", to_base: 0.017_758_164_062_5, temp: None }),
        ("uk fl oz", UnitDef { category: Volume, label: "uk fl oz", to_base: 0.028_413_062_5, temp: None }),
        ("uk floz", UnitDef { category: Volume, label: "uk fl oz", to_base: 0.028_413_062_5, temp: None }),
        ("imp fl oz", UnitDef { category: Volume, label: "uk fl oz", to_base: 0.028_413_062_5, temp: None }),
        ("imperial fl oz", UnitDef { category: Volume, label: "uk fl oz", to_base: 0.028_413_062_5, temp: None }),
        ("uk fluid ounce", UnitDef { category: Volume, label: "uk fl oz", to_base: 0.028_413_062_5, temp: None }),
        ("uk fluid ounces", UnitDef { category: Volume, label: "uk fl oz", to_base: 0.028_413_062_5, temp: None }),
        ("uk cup", UnitDef { category: Volume, label: "uk cup", to_base: 0.284_130_625, temp: None }),
        ("uk cups", UnitDef { category: Volume, label: "uk cup", to_base: 0.284_130_625, temp: None }),
        ("imp cup", UnitDef { category: Volume, label: "uk cup", to_base: 0.284_130_625, temp: None }),
        ("imperial cup", UnitDef { category: Volume, label: "uk cup", to_base: 0.284_130_625, temp: None }),
        ("uk pt", UnitDef { category: Volume, label: "uk pt", to_base: 0.568_261_25, temp: None }),
        ("uk pint", UnitDef { category: Volume, label: "uk pt", to_base: 0.568_261_25, temp: None }),
        ("uk pints", UnitDef { category: Volume, label: "uk pt", to_base: 0.568_261_25, temp: None }),
        ("imp pt", UnitDef { category: Volume, label: "uk pt", to_base: 0.568_261_25, temp: None }),
        ("imperial pint", UnitDef { category: Volume, label: "uk pt", to_base: 0.568_261_25, temp: None }),
        ("imperial pints", UnitDef { category: Volume, label: "uk pt", to_base: 0.568_261_25, temp: None }),
        ("uk qt", UnitDef { category: Volume, label: "uk qt", to_base: 1.136_522_5, temp: None }),
        ("uk quart", UnitDef { category: Volume, label: "uk qt", to_base: 1.136_522_5, temp: None }),
        ("uk quarts", UnitDef { category: Volume, label: "uk qt", to_base: 1.136_522_5, temp: None }),
        ("imp qt", UnitDef { category: Volume, label: "uk qt", to_base: 1.136_522_5, temp: None }),
        ("imperial quart", UnitDef { category: Volume, label: "uk qt", to_base: 1.136_522_5, temp: None }),
        ("imperial quarts", UnitDef { category: Volume, label: "uk qt", to_base: 1.136_522_5, temp: None }),
        ("uk gal", UnitDef { category: Volume, label: "uk gal", to_base: 4.546_09, temp: None }),
        ("uk gallon", UnitDef { category: Volume, label: "uk gal", to_base: 4.546_09, temp: None }),
        ("uk gallons", UnitDef { category: Volume, label: "uk gal", to_base: 4.546_09, temp: None }),
        ("imp gal", UnitDef { category: Volume, label: "uk gal", to_base: 4.546_09, temp: None }),
        ("imperial gallon", UnitDef { category: Volume, label: "uk gal", to_base: 4.546_09, temp: None }),
        ("imperial gallons", UnitDef { category: Volume, label: "uk gal", to_base: 4.546_09, temp: None }),

        // --- Mass (base: grams) ---
        ("ug", UnitDef { category: Mass, label: "µg", to_base: 1e-6, temp: None }),
        ("µg", UnitDef { category: Mass, label: "µg", to_base: 1e-6, temp: None }),
        ("μg", UnitDef { category: Mass, label: "µg", to_base: 1e-6, temp: None }),
        ("mcg", UnitDef { category: Mass, label: "µg", to_base: 1e-6, temp: None }),
        ("microgram", UnitDef { category: Mass, label: "µg", to_base: 1e-6, temp: None }),
        ("micrograms", UnitDef { category: Mass, label: "µg", to_base: 1e-6, temp: None }),
        ("mg", UnitDef { category: Mass, label: "mg", to_base: 0.001, temp: None }),
        ("milligram", UnitDef { category: Mass, label: "mg", to_base: 0.001, temp: None }),
        ("milligrams", UnitDef { category: Mass, label: "mg", to_base: 0.001, temp: None }),
        ("cg", UnitDef { category: Mass, label: "cg", to_base: 0.01, temp: None }),
        ("centigram", UnitDef { category: Mass, label: "cg", to_base: 0.01, temp: None }),
        ("centigrams", UnitDef { category: Mass, label: "cg", to_base: 0.01, temp: None }),
        ("dg", UnitDef { category: Mass, label: "dg", to_base: 0.1, temp: None }),
        ("decigram", UnitDef { category: Mass, label: "dg", to_base: 0.1, temp: None }),
        ("decigrams", UnitDef { category: Mass, label: "dg", to_base: 0.1, temp: None }),
        ("g", UnitDef { category: Mass, label: "g", to_base: 1.0, temp: None }),
        ("gram", UnitDef { category: Mass, label: "g", to_base: 1.0, temp: None }),
        ("grams", UnitDef { category: Mass, label: "g", to_base: 1.0, temp: None }),
        ("gramme", UnitDef { category: Mass, label: "g", to_base: 1.0, temp: None }),
        ("grammes", UnitDef { category: Mass, label: "g", to_base: 1.0, temp: None }),
        ("kg", UnitDef { category: Mass, label: "kg", to_base: 1000.0, temp: None }),
        ("kilogram", UnitDef { category: Mass, label: "kg", to_base: 1000.0, temp: None }),
        ("kilograms", UnitDef { category: Mass, label: "kg", to_base: 1000.0, temp: None }),
        ("kilogramme", UnitDef { category: Mass, label: "kg", to_base: 1000.0, temp: None }),
        ("kilogrammes", UnitDef { category: Mass, label: "kg", to_base: 1000.0, temp: None }),
        ("kilo", UnitDef { category: Mass, label: "kg", to_base: 1000.0, temp: None }),
        ("kilos", UnitDef { category: Mass, label: "kg", to_base: 1000.0, temp: None }),
        ("t", UnitDef { category: Mass, label: "t", to_base: 1_000_000.0, temp: None }),
        ("tonne", UnitDef { category: Mass, label: "t", to_base: 1_000_000.0, temp: None }),
        ("tonnes", UnitDef { category: Mass, label: "t", to_base: 1_000_000.0, temp: None }),
        ("metric ton", UnitDef { category: Mass, label: "t", to_base: 1_000_000.0, temp: None }),
        ("metric tons", UnitDef { category: Mass, label: "t", to_base: 1_000_000.0, temp: None }),
        ("mt", UnitDef { category: Mass, label: "t", to_base: 1_000_000.0, temp: None }),
        ("ct", UnitDef { category: Mass, label: "ct", to_base: 0.2, temp: None }),
        ("carat", UnitDef { category: Mass, label: "ct", to_base: 0.2, temp: None }),
        ("carats", UnitDef { category: Mass, label: "ct", to_base: 0.2, temp: None }),
        ("gr", UnitDef { category: Mass, label: "gr", to_base: 0.064_798_91, temp: None }),
        ("grain", UnitDef { category: Mass, label: "gr", to_base: 0.064_798_91, temp: None }),
        ("grains", UnitDef { category: Mass, label: "gr", to_base: 0.064_798_91, temp: None }),
        ("dr", UnitDef { category: Mass, label: "dr", to_base: 1.771_845_195_312_5, temp: None }),
        ("dram", UnitDef { category: Mass, label: "dr", to_base: 1.771_845_195_312_5, temp: None }),
        ("drams", UnitDef { category: Mass, label: "dr", to_base: 1.771_845_195_312_5, temp: None }),
        ("oz", UnitDef { category: Mass, label: "oz", to_base: 28.349_523_125, temp: None }),
        ("ounce", UnitDef { category: Mass, label: "oz", to_base: 28.349_523_125, temp: None }),
        ("ounces", UnitDef { category: Mass, label: "oz", to_base: 28.349_523_125, temp: None }),
        ("ozt", UnitDef { category: Mass, label: "ozt", to_base: 31.103_476_8, temp: None }),
        ("troy oz", UnitDef { category: Mass, label: "ozt", to_base: 31.103_476_8, temp: None }),
        ("troy ounce", UnitDef { category: Mass, label: "ozt", to_base: 31.103_476_8, temp: None }),
        ("troy ounces", UnitDef { category: Mass, label: "ozt", to_base: 31.103_476_8, temp: None }),
        ("lb", UnitDef { category: Mass, label: "lb", to_base: 453.592_37, temp: None }),
        ("lbs", UnitDef { category: Mass, label: "lb", to_base: 453.592_37, temp: None }),
        ("pound", UnitDef { category: Mass, label: "lb", to_base: 453.592_37, temp: None }),
        ("pounds", UnitDef { category: Mass, label: "lb", to_base: 453.592_37, temp: None }),
        ("st", UnitDef { category: Mass, label: "st", to_base: 6350.293_18, temp: None }),
        ("stone", UnitDef { category: Mass, label: "st", to_base: 6350.293_18, temp: None }),
        ("stones", UnitDef { category: Mass, label: "st", to_base: 6350.293_18, temp: None }),
        ("cwt", UnitDef { category: Mass, label: "cwt", to_base: 45_359.237, temp: None }),
        ("hundredweight", UnitDef { category: Mass, label: "cwt", to_base: 45_359.237, temp: None }),
        ("us cwt", UnitDef { category: Mass, label: "cwt", to_base: 45_359.237, temp: None }),
        ("uk cwt", UnitDef { category: Mass, label: "uk cwt", to_base: 50_802.345_44, temp: None }),
        ("long cwt", UnitDef { category: Mass, label: "uk cwt", to_base: 50_802.345_44, temp: None }),
        ("ton", UnitDef { category: Mass, label: "short ton", to_base: 907_184.74, temp: None }),
        ("tons", UnitDef { category: Mass, label: "short ton", to_base: 907_184.74, temp: None }),
        ("short ton", UnitDef { category: Mass, label: "short ton", to_base: 907_184.74, temp: None }),
        ("short tons", UnitDef { category: Mass, label: "short ton", to_base: 907_184.74, temp: None }),
        ("us ton", UnitDef { category: Mass, label: "short ton", to_base: 907_184.74, temp: None }),
        ("us tons", UnitDef { category: Mass, label: "short ton", to_base: 907_184.74, temp: None }),
        ("long ton", UnitDef { category: Mass, label: "long ton", to_base: 1_016_046.908_8, temp: None }),
        ("long tons", UnitDef { category: Mass, label: "long ton", to_base: 1_016_046.908_8, temp: None }),
        ("uk ton", UnitDef { category: Mass, label: "long ton", to_base: 1_016_046.908_8, temp: None }),
        ("uk tons", UnitDef { category: Mass, label: "long ton", to_base: 1_016_046.908_8, temp: None }),
        ("imperial ton", UnitDef { category: Mass, label: "long ton", to_base: 1_016_046.908_8, temp: None }),
        ("imperial tons", UnitDef { category: Mass, label: "long ton", to_base: 1_016_046.908_8, temp: None }),

        // --- Temperature ---
        ("c", UnitDef { category: Temperature, label: "°C", to_base: 1.0, temp: Some(TempScale::Celsius) }),
        ("°c", UnitDef { category: Temperature, label: "°C", to_base: 1.0, temp: Some(TempScale::Celsius) }),
        ("degc", UnitDef { category: Temperature, label: "°C", to_base: 1.0, temp: Some(TempScale::Celsius) }),
        ("deg c", UnitDef { category: Temperature, label: "°C", to_base: 1.0, temp: Some(TempScale::Celsius) }),
        ("celsius", UnitDef { category: Temperature, label: "°C", to_base: 1.0, temp: Some(TempScale::Celsius) }),
        ("centigrade", UnitDef { category: Temperature, label: "°C", to_base: 1.0, temp: Some(TempScale::Celsius) }),
        ("f", UnitDef { category: Temperature, label: "°F", to_base: 1.0, temp: Some(TempScale::Fahrenheit) }),
        ("°f", UnitDef { category: Temperature, label: "°F", to_base: 1.0, temp: Some(TempScale::Fahrenheit) }),
        ("degf", UnitDef { category: Temperature, label: "°F", to_base: 1.0, temp: Some(TempScale::Fahrenheit) }),
        ("deg f", UnitDef { category: Temperature, label: "°F", to_base: 1.0, temp: Some(TempScale::Fahrenheit) }),
        ("fahrenheit", UnitDef { category: Temperature, label: "°F", to_base: 1.0, temp: Some(TempScale::Fahrenheit) }),
        ("k", UnitDef { category: Temperature, label: "K", to_base: 1.0, temp: Some(TempScale::Kelvin) }),
        ("°k", UnitDef { category: Temperature, label: "K", to_base: 1.0, temp: Some(TempScale::Kelvin) }),
        ("kelvin", UnitDef { category: Temperature, label: "K", to_base: 1.0, temp: Some(TempScale::Kelvin) }),
    ];

    TABLE
}

fn unit_map() -> &'static HashMap<&'static str, UnitDef> {
    static MAP: OnceLock<HashMap<&'static str, UnitDef>> = OnceLock::new();
    MAP.get_or_init(|| unit_table().iter().copied().collect())
}

fn lookup_unit(raw: &str) -> Option<UnitDef> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let map = unit_map();
    if trimmed.is_ascii() && trimmed.len() <= 64 {
        let mut buf = [0u8; 64];
        let mut len = 0usize;
        let mut in_ws = false;
        for &b in trimmed.as_bytes() {
            if b.is_ascii_whitespace() {
                if !in_ws {
                    buf[len] = b' ';
                    len += 1;
                    in_ws = true;
                }
            } else {
                buf[len] = b.to_ascii_lowercase();
                len += 1;
                in_ws = false;
            }
        }
        let key = std::str::from_utf8(&buf[..len]).ok()?;
        return map.get(key).copied();
    }

    let mut key = String::with_capacity(trimmed.len());
    let mut first = true;
    for part in trimmed.split_whitespace() {
        if !first {
            key.push(' ');
        }
        first = false;
        for ch in part.chars() {
            for lc in ch.to_lowercase() {
                key.push(lc);
            }
        }
    }
    map.get(key.as_str()).copied()
}

fn split_lhs_unit<'a>(lhs: &'a str, category: UnitCategory) -> Option<(UnitDef, &'a str)> {
    let trimmed = lhs.trim();
    let mut best: Option<(usize, UnitDef, &'a str)> = None;

    for &(name, def) in unit_table() {
        if def.category != category {
            continue;
        }
        if let Some(prefix_len) = strip_unit_suffix_ci(trimmed, name) {
            let prefix = trimmed[..prefix_len].trim();
            if prefix.is_empty() {
                continue;
            }
            // Boundary check: the character right before the unit must not be an ASCII letter
            // (so `10 ham` does not match `m`), unless separated by whitespace.
            let char_before = trimmed[..prefix_len].chars().next_back();
            let valid_boundary = match char_before {
                None => false,
                Some(c) if c.is_whitespace() => true,
                Some(c) if !c.is_ascii_alphabetic() => true,
                Some(_) => false,
            };
            if valid_boundary {
                let matched_len = trimmed.len() - prefix_len;
                if best.as_ref().is_none_or(|(b_len, _, _)| matched_len > *b_len) {
                    best = Some((matched_len, def, prefix));
                }
            }
        }
    }

    best.map(|(_, def, prefix)| (def, prefix))
}

fn strip_unit_suffix_ci(haystack: &str, suffix: &str) -> Option<usize> {
    let mut h_chars = haystack.char_indices().rev();
    let mut start_idx = haystack.len();
    for s_ch in suffix.chars().rev() {
        let (idx, h_ch) = h_chars.next()?;
        if s_ch.is_ascii() && h_ch.is_ascii() {
            if !s_ch.eq_ignore_ascii_case(&h_ch) {
                return None;
            }
        } else if h_ch.to_lowercase().ne(s_ch.to_lowercase()) {
            return None;
        }
        start_idx = idx;
    }
    Some(start_idx)
}

fn convert_unit(value: f64, src: UnitDef, dst: UnitDef) -> Option<f64> {
    if src.category != dst.category {
        return None;
    }
    let result = match (src.temp, dst.temp) {
        (Some(s), Some(d)) => {
            let celsius = match s {
                TempScale::Celsius => value,
                TempScale::Fahrenheit => (value - 32.0) * 5.0 / 9.0,
                TempScale::Kelvin => value - 273.15,
            };
            match d {
                TempScale::Celsius => celsius,
                TempScale::Fahrenheit => celsius * 9.0 / 5.0 + 32.0,
                TempScale::Kelvin => celsius + 273.15,
            }
        }
        (None, None) => (value * src.to_base) / dst.to_base,
        _ => return None,
    };
    result.is_finite().then_some(result)
}

// ============================================================================
// Expression Lexer & Recursive Descent Parser
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FuncKind {
    Sqrt,
    Cbrt,
    Log,
    Ln,
    Log2,
    Ceil,
    Floor,
    Round,
    Abs,
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(f64),
    Percent,
    Of,
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Bang,
    DoubleBang,
    SqrtPrefix,
    CbrtPrefix,
    LParen,
    RParen,
    Func(FuncKind),
}

fn token_ends_value(tok: Option<&Token>) -> bool {
    matches!(
        tok,
        Some(Token::Number(_) | Token::RParen | Token::Bang | Token::DoubleBang | Token::Percent)
    )
}

fn tokenize(input: &str) -> Option<Vec<Token>> {
    if !input.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let n = chars.len();
    let mut i = 0;
    let mut tokens: Vec<Token> = Vec::new();

    while i < n {
        let (byte_pos, ch) = chars[i];

        if ch.is_whitespace() || is_currency_symbol_char(ch) {
            i += 1;
            continue;
        }

        // Numbers (including leading `.` followed by digit)
        if ch.is_ascii_digit()
            || (ch == '.' && i + 1 < n && chars[i + 1].1.is_ascii_digit())
        {
            let start_byte = byte_pos;
            let mut end_idx = i;
            let mut has_comma = false;

            while end_idx < n {
                let c = chars[end_idx].1;
                if c.is_ascii_digit() {
                    end_idx += 1;
                } else if (c == '.' || c == ',')
                    && end_idx + 1 < n
                    && chars[end_idx + 1].1.is_ascii_digit()
                {
                    if c == ',' {
                        has_comma = true;
                    }
                    end_idx += 1;
                } else {
                    break;
                }
            }

            // Optional scientific notation exponent (e.g. `1.5e-4`, `2E10`)
            if !has_comma && end_idx < n && (chars[end_idx].1 == 'e' || chars[end_idx].1 == 'E') {
                let mut exp_idx = end_idx + 1;
                if exp_idx < n && (chars[exp_idx].1 == '+' || chars[exp_idx].1 == '-') {
                    exp_idx += 1;
                }
                if exp_idx < n && chars[exp_idx].1.is_ascii_digit() {
                    while exp_idx < n && chars[exp_idx].1.is_ascii_digit() {
                        exp_idx += 1;
                    }
                    end_idx = exp_idx;
                }
            }

            let end_byte = if end_idx < n { chars[end_idx].0 } else { input.len() };
            let num_str = &input[start_byte..end_byte];
            let val = parse_locale_number(num_str)?;
            tokens.push(Token::Number(val));
            i = end_idx;
            continue;
        }

        // Operators & punctuation
        match ch {
            '+' => {
                tokens.push(Token::Plus);
                i += 1;
                continue;
            }
            '-' | '−' => {
                tokens.push(Token::Minus);
                i += 1;
                continue;
            }
            '*' => {
                if i + 1 < n && chars[i + 1].1 == '*' {
                    tokens.push(Token::Caret);
                    i += 2;
                } else {
                    tokens.push(Token::Star);
                    i += 1;
                }
                continue;
            }
            '×' => {
                tokens.push(Token::Star);
                i += 1;
                continue;
            }
            '/' | '÷' => {
                tokens.push(Token::Slash);
                i += 1;
                continue;
            }
            '^' => {
                tokens.push(Token::Caret);
                i += 1;
                continue;
            }
            '!' => {
                if i + 1 < n && chars[i + 1].1 == '!' {
                    tokens.push(Token::DoubleBang);
                    i += 2;
                } else {
                    tokens.push(Token::Bang);
                    i += 1;
                }
                continue;
            }
            '%' => {
                tokens.push(Token::Percent);
                i += 1;
                continue;
            }
            '√' => {
                tokens.push(Token::SqrtPrefix);
                i += 1;
                continue;
            }
            '∛' => {
                tokens.push(Token::CbrtPrefix);
                i += 1;
                continue;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
                continue;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
                continue;
            }
            _ => {}
        }

        // Standalone `x` / `X` multiplication operator (e.g. `3 x 4`, `3X4`, `(2+1)x4`)
        if (ch == 'x' || ch == 'X')
            && token_ends_value(tokens.last())
            && (i + 1 >= n || !chars[i + 1].1.is_ascii_alphabetic())
        {
            tokens.push(Token::Star);
            i += 1;
            continue;
        }

        // Identifiers: math functions, `of` after `%`, or prose words (including hyphenated prose like `t-shirt`)
        if ch.is_alphabetic() {
            let start_byte = byte_pos;
            let mut end_idx = i + 1;
            while end_idx < n {
                let c = chars[end_idx].1;
                if c.is_alphanumeric() || c == '_' {
                    end_idx += 1;
                } else if c == '-'
                    && end_idx + 1 < n
                    && chars[end_idx + 1].1.is_alphabetic()
                {
                    // Hyphenated prose word (e.g. `t-shirt`, `co-op`)
                    end_idx += 1;
                } else {
                    break;
                }
            }
            let end_byte = if end_idx < n { chars[end_idx].0 } else { input.len() };
            let word = &input[start_byte..end_byte];

            if word.eq_ignore_ascii_case("of") && matches!(tokens.last(), Some(Token::Percent)) {
                tokens.push(Token::Of);
            } else if let Some(func) = if word.eq_ignore_ascii_case("sqrt") {
                Some(FuncKind::Sqrt)
            } else if word.eq_ignore_ascii_case("cbrt") {
                Some(FuncKind::Cbrt)
            } else if word.eq_ignore_ascii_case("log") || word.eq_ignore_ascii_case("log10") {
                Some(FuncKind::Log)
            } else if word.eq_ignore_ascii_case("ln") {
                Some(FuncKind::Ln)
            } else if word.eq_ignore_ascii_case("log2") {
                Some(FuncKind::Log2)
            } else if word.eq_ignore_ascii_case("ceil") {
                Some(FuncKind::Ceil)
            } else if word.eq_ignore_ascii_case("floor") {
                Some(FuncKind::Floor)
            } else if word.eq_ignore_ascii_case("round") {
                Some(FuncKind::Round)
            } else if word.eq_ignore_ascii_case("abs") {
                Some(FuncKind::Abs)
            } else {
                None
            } {
                // Recognize function if followed by `(` (ignoring spaces) or directly by a number/root
                let mut look = end_idx;
                while look < n && chars[look].1.is_whitespace() {
                    look += 1;
                }
                if look < n
                    && (chars[look].1 == '('
                        || chars[look].1.is_ascii_digit()
                        || chars[look].1 == '.'
                        || chars[look].1 == '-'
                        || chars[look].1 == '√'
                        || chars[look].1 == '∛')
                {
                    tokens.push(Token::Func(func));
                }
                // Otherwise ignore as prose word (e.g. `round trip $50`).
            }
            // Any other word is stripped as descriptive prose!
            i = end_idx;
            continue;
        }

        // Ignore incidental punctuation in prose (e.g. commas, quotes, `#`, `@`, etc.)
        i += 1;
    }

    if tokens.is_empty() {
        return None;
    }

    Some(tokens)
}

fn evaluate_expression(expr: &str) -> Option<f64> {
    let tokens = tokenize(expr)?;
    let mut parser = Parser { tokens: &tokens, pos: 0 };
    let (val, is_pct) = parser.parse_expr()?;
    if parser.pos != parser.tokens.len() {
        return None;
    }
    let final_val = if is_pct { val / 100.0 } else { val };
    final_val.is_finite().then_some(final_val)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_expr(&mut self) -> Option<(f64, bool)> {
        let (mut acc, mut lhs_pct) = self.parse_term()?;
        while let Some(op @ (Token::Plus | Token::Minus)) = self.peek().cloned() {
            self.pos += 1;
            if lhs_pct {
                acc /= 100.0;
                lhs_pct = false;
            }
            let (rhs, rhs_pct) = self.parse_term()?;
            match (op, rhs_pct) {
                (Token::Plus, true) => acc += acc * (rhs / 100.0),
                (Token::Minus, true) => acc -= acc * (rhs / 100.0),
                (Token::Plus, false) => acc += rhs,
                (Token::Minus, false) => acc -= rhs,
                _ => unreachable!(),
            }
        }
        Some((acc, lhs_pct))
    }

    fn parse_term(&mut self) -> Option<(f64, bool)> {
        let (mut acc, mut lhs_pct) = self.parse_unary()?;
        loop {
            match self.peek() {
                Some(Token::Star) => {
                    self.pos += 1;
                    if lhs_pct {
                        acc /= 100.0;
                        lhs_pct = false;
                    }
                    let (rhs, rhs_pct) = self.parse_unary()?;
                    let rhs_val = if rhs_pct { rhs / 100.0 } else { rhs };
                    acc *= rhs_val;
                }
                Some(Token::Slash) => {
                    self.pos += 1;
                    if lhs_pct {
                        acc /= 100.0;
                        lhs_pct = false;
                    }
                    let (rhs, rhs_pct) = self.parse_unary()?;
                    let rhs_val = if rhs_pct { rhs / 100.0 } else { rhs };
                    if rhs_val == 0.0 {
                        return None;
                    }
                    acc /= rhs_val;
                }
                // Implicit multiplication: `2(3 + 4)`, `2√16`, `(2+1)(3+1)`
                Some(Token::LParen | Token::Func(_) | Token::SqrtPrefix | Token::CbrtPrefix) => {
                    if lhs_pct {
                        acc /= 100.0;
                        lhs_pct = false;
                    }
                    let (rhs, rhs_pct) = self.parse_unary()?;
                    let rhs_val = if rhs_pct { rhs / 100.0 } else { rhs };
                    acc *= rhs_val;
                }
                _ => break,
            }
        }
        Some((acc, lhs_pct))
    }

    fn parse_unary(&mut self) -> Option<(f64, bool)> {
        match self.peek() {
            Some(Token::Plus) => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.pos += 1;
                let (val, is_pct) = self.parse_unary()?;
                Some((-val, is_pct))
            }
            _ => self.parse_power(),
        }
    }

    fn parse_power(&mut self) -> Option<(f64, bool)> {
        let (base, base_pct) = self.parse_postfix()?;
        if matches!(self.peek(), Some(Token::Caret)) {
            self.pos += 1;
            let base_val = if base_pct { base / 100.0 } else { base };
            let (exp, exp_pct) = self.parse_unary()?;
            let exp_val = if exp_pct { exp / 100.0 } else { exp };
            let res = base_val.powf(exp_val);
            if !res.is_finite() {
                return None;
            }
            return Some((res, false));
        }
        Some((base, base_pct))
    }

    fn parse_postfix(&mut self) -> Option<(f64, bool)> {
        let (mut val, mut is_pct) = self.parse_root()?;
        loop {
            match self.peek() {
                Some(Token::DoubleBang) => {
                    self.pos += 1;
                    if is_pct {
                        val /= 100.0;
                        is_pct = false;
                    }
                    val = double_factorial(val)?;
                }
                Some(Token::Bang) => {
                    self.pos += 1;
                    if is_pct {
                        val /= 100.0;
                        is_pct = false;
                    }
                    val = factorial(val)?;
                }
                Some(Token::Percent) => {
                    self.pos += 1;
                    if matches!(self.peek(), Some(Token::Of)) {
                        self.pos += 1;
                        let (rhs, rhs_pct) = self.parse_unary()?;
                        let rhs_val = if rhs_pct { rhs / 100.0 } else { rhs };
                        val = (val / 100.0) * rhs_val;
                        is_pct = false;
                    } else if is_pct {
                        val /= 100.0;
                    } else {
                        is_pct = true;
                    }
                }
                _ => break,
            }
        }
        Some((val, is_pct))
    }

    fn parse_root(&mut self) -> Option<(f64, bool)> {
        match self.peek() {
            Some(Token::SqrtPrefix) => {
                self.pos += 1;
                let (v, pct) = self.parse_root()?;
                let arg = if pct { v / 100.0 } else { v };
                if arg < 0.0 {
                    return None;
                }
                Some((arg.sqrt(), false))
            }
            Some(Token::CbrtPrefix) => {
                self.pos += 1;
                let (v, pct) = if matches!(self.peek(), Some(Token::Minus | Token::Plus)) {
                    self.parse_unary()?
                } else {
                    self.parse_root()?
                };
                let arg = if pct { v / 100.0 } else { v };
                Some((arg.cbrt(), false))
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<(f64, bool)> {
        match self.next()?.clone() {
            Token::Number(v) => Some((v, false)),
            Token::LParen => {
                let (v, is_pct) = self.parse_expr()?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return None;
                }
                Some((v, is_pct))
            }
            Token::Func(func) => {
                let arg = if matches!(self.peek(), Some(Token::LParen)) {
                    self.pos += 1;
                    let (v, is_pct) = self.parse_expr()?;
                    if !matches!(self.next(), Some(Token::RParen)) {
                        return None;
                    }
                    if is_pct { v / 100.0 } else { v }
                } else {
                    let (v, is_pct) = self.parse_unary()?;
                    if is_pct { v / 100.0 } else { v }
                };
                let result = apply_func(func, arg)?;
                Some((result, false))
            }
            _ => None,
        }
    }
}

fn apply_func(func: FuncKind, arg: f64) -> Option<f64> {
    let val = match func {
        FuncKind::Sqrt => {
            if arg < 0.0 {
                return None;
            }
            arg.sqrt()
        }
        FuncKind::Cbrt => arg.cbrt(),
        FuncKind::Log => {
            if arg <= 0.0 {
                return None;
            }
            arg.log10()
        }
        FuncKind::Ln => {
            if arg <= 0.0 {
                return None;
            }
            arg.ln()
        }
        FuncKind::Log2 => {
            if arg <= 0.0 {
                return None;
            }
            arg.log2()
        }
        FuncKind::Ceil => arg.ceil(),
        FuncKind::Floor => arg.floor(),
        FuncKind::Round => arg.round(),
        FuncKind::Abs => arg.abs(),
    };
    val.is_finite().then_some(val)
}

fn factorial(val: f64) -> Option<f64> {
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let rounded = val.round();
    if (val - rounded).abs() > 1e-9 || rounded > 170.0 {
        return None;
    }
    let n = rounded as u64;
    let mut acc = 1.0_f64;
    for k in 2..=n {
        acc *= k as f64;
    }
    acc.is_finite().then_some(acc)
}

fn double_factorial(val: f64) -> Option<f64> {
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let rounded = val.round();
    if (val - rounded).abs() > 1e-9 || rounded > 300.0 {
        return None;
    }
    let mut n = rounded as u64;
    let mut acc = 1.0_f64;
    while n > 1 {
        acc *= n as f64;
        n -= 2;
    }
    acc.is_finite().then_some(acc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f64, b: f64, eps: f64) {
        assert!(
            (a - b).abs() <= eps,
            "expected {a} to be within {eps} of {b}"
        );
    }

    #[test]
    fn default_currency_rates_has_at_least_50_currencies_and_merges_priority() {
        let defaults = default_currency_rates();
        assert!(defaults.len() >= 50);
        for code in [
            "USD", "EUR", "GBP", "JPY", "CAD", "AUD", "CHF", "CNY", "CNH", "HKD", "SGD", "KRW",
            "INR", "MXN", "BRL", "SEK", "NOK", "DKK", "NZD", "ZAR", "TRY", "RUB", "PLN", "CZK",
            "THB", "VND", "PHP", "IDR", "MYR", "TWD", "NTD", "ILS", "AED", "SAR", "ARS", "CLP",
            "COP", "PEN", "UAH", "NGN", "BTC", "ETH", "SOL", "DOGE", "ADA", "AVAX", "DOT", "LINK",
            "LTC", "XRP", "BNB", "DAI", "USDC", "USDT",
        ] {
            assert!(defaults.contains_key(code), "missing {code}");
        }

        let mut fetched = BTreeMap::new();
        fetched.insert("eur".into(), 0.95);
        fetched.insert("jpy".into(), 160.0);

        let mut settings = Settings::default();
        settings.math_custom_rates.insert("eur".into(), 0.85);

        let ctx = MathContext::from_settings(&settings, &fetched);
        assert_eq!(ctx.lookup_rate("EUR"), Some(0.85));
        assert_eq!(ctx.lookup_rate("JPY"), Some(160.0));
        assert_eq!(ctx.lookup_rate("USD"), Some(1.0));
    }

    #[test]
    fn format_number_handles_negatives_negative_zero_digits_and_separators() {
        assert_eq!(format_number(1234567.89, 2, true), "1,234,567.89");
        assert_eq!(format_number(1234567.89, 2, false), "1234567.89");
        assert_eq!(format_number(-1234.5, 2, true), "-1,234.50");
        assert_eq!(format_number(-0.0, 2, true), "0.00");
        assert_eq!(format_number(-0.0001, 2, true), "0.00");
        assert_eq!(format_number(-0.0, 1, false), "0.0");
        assert_eq!(format_number(1234.56, 0, true), "1,235");
        assert_eq!(format_number(1.2345678, 7, false), "1.2345678");
        assert_eq!(format_number(1.23456789, 99, false), "1.2345679");
    }

    #[test]
    fn arithmetic_precedence_power_and_operators() {
        let ctx = MathContext::default();
        let note = "\
math
2 + 3 * 4 =
(2 + 3) * 4 =
2 ^ 3 ^ 2 =
2 ** 4 =
10 ÷ 2 =
3 x 4 =
3 X 5 =
-2^2 =
(-2)^2 =
2^-3 =
";
        let eval = evaluate_math_note(note, &ctx);
        assert_eq!(eval.line_results[&1].value, 14.0);
        assert_eq!(eval.line_results[&2].value, 20.0);
        assert_eq!(eval.line_results[&3].value, 512.0);
        assert_eq!(eval.line_results[&4].value, 16.0);
        assert_eq!(eval.line_results[&5].value, 5.0);
        assert_eq!(eval.line_results[&6].value, 12.0);
        assert_eq!(eval.line_results[&7].value, 15.0);
        assert_eq!(eval.line_results[&8].value, -4.0);
        assert_eq!(eval.line_results[&9].value, 4.0);
        approx_eq(eval.line_results[&10].value, 0.125, 1e-12);
    }

    #[test]
    fn colloquial_percentages_work() {
        let ctx = MathContext::default();
        let note = "\
math
100 + 15% =
100 - 20% =
50% of 200 =
200 * 15% =
100 + 15% of 200 =
100 + 10% + 10% =
";
        let eval = evaluate_math_note(note, &ctx);
        approx_eq(eval.line_results[&1].value, 115.0, 1e-9);
        approx_eq(eval.line_results[&2].value, 80.0, 1e-9);
        approx_eq(eval.line_results[&3].value, 100.0, 1e-9);
        approx_eq(eval.line_results[&4].value, 30.0, 1e-9);
        approx_eq(eval.line_results[&5].value, 130.0, 1e-9);
        approx_eq(eval.line_results[&6].value, 121.0, 1e-9);
    }

    #[test]
    fn advanced_math_functions_roots_and_factorials() {
        let ctx = MathContext::default();
        let note = "\
math
5! =
6!! =
7!! =
√16 =
∛8 =
∛-8 =
sqrt(25) + cbrt(27) =
log(1000) =
ln(1) =
log2(64) =
ceil(2.1) + floor(2.9) + round(2.5) + abs(-7) =
";
        let eval = evaluate_math_note(note, &ctx);
        assert_eq!(eval.line_results[&1].value, 120.0);
        assert_eq!(eval.line_results[&2].value, 48.0);
        assert_eq!(eval.line_results[&3].value, 105.0);
        assert_eq!(eval.line_results[&4].value, 4.0);
        assert_eq!(eval.line_results[&5].value, 2.0);
        assert_eq!(eval.line_results[&6].value, -2.0);
        assert_eq!(eval.line_results[&7].value, 8.0);
        approx_eq(eval.line_results[&8].value, 3.0, 1e-12);
        approx_eq(eval.line_results[&9].value, 0.0, 1e-12);
        approx_eq(eval.line_results[&10].value, 6.0, 1e-12);
        assert_eq!(eval.line_results[&11].value, 15.0);
    }

    #[test]
    fn prose_stripping_and_locale_numbers() {
        let ctx = MathContext::default();
        let note = "\
math: Expenses
3 coffees * 4.50 =
rent $1,200 + utilities $150 =
t-shirt $20 + hat $15 =
1.000,25 + 2.000,75 =
1,000.25 + 500.75 =
// comment 999 + 1 =
https://example.com
";
        let eval = evaluate_math_note(note, &ctx);
        assert_eq!(eval.line_results[&1].formatted, "13.50");
        assert_eq!(eval.line_results[&2].formatted, "1,350.00");
        assert_eq!(eval.line_results[&3].formatted, "35.00");
        assert_eq!(eval.line_results[&4].formatted, "3,001.00");
        assert_eq!(eval.line_results[&5].formatted, "1,501.00");
        assert!(!eval.line_results.contains_key(&6));
        assert!(!eval.line_results.contains_key(&7));
    }

    #[test]
    fn variables_ans_subtotals_and_autocomplete() {
        let ctx = MathContext::default();
        let note = "\
math: Budget
monthly rent: 1200
utilities: 150 =
monthly rent + utilities =
ans * 12 =
subtotal: total =
bonus: 500
total =
";
        let eval = evaluate_math_note(note, &ctx);
        assert_eq!(eval.line_results[&1].value, 1200.0);
        assert!(eval.line_results[&1].is_variable_assignment);
        assert_eq!(eval.line_results[&2].value, 150.0);
        assert_eq!(eval.line_results[&3].value, 1350.0);
        assert_eq!(eval.line_results[&4].value, 16200.0);
        // subtotal = 1200 + 150 + 1350 + 16200 = 18900
        assert_eq!(eval.line_results[&5].value, 18900.0);
        assert!(eval.line_results[&5].is_total);
        assert_eq!(eval.line_results[&5].variable_name.as_deref(), Some("subtotal"));
        // bonus = 500, final total excludes earlier total line -> 18900 + 500 = 19400
        assert_eq!(eval.line_results[&7].value, 19400.0);
        assert!(eval.line_results[&7].is_total);

        assert!(autocomplete_variables("mo", &eval).is_empty());
        let ac = autocomplete_variables("MON", &eval);
        assert_eq!(ac, vec![("monthly rent".to_string(), 1200.0)]);
    }

    #[test]
    fn currency_conversions_explicit_implicit_and_symbols() {
        let ctx = MathContext::default();
        let note = "\
math
10 USD to EUR =
$10 to JPY =
$10 =
€92 to USD =
budget: $100 to EUR =
budget * 2 =
";
        let eval = evaluate_math_note(note, &ctx);
        approx_eq(eval.line_results[&1].value, 9.2, 1e-9);
        assert_eq!(eval.line_results[&1].unit_or_currency.as_deref(), Some("EUR"));
        assert_eq!(eval.line_results[&1].formatted, "9.20 EUR");

        approx_eq(eval.line_results[&2].value, 1550.0, 1e-9);
        assert_eq!(eval.line_results[&2].unit_or_currency.as_deref(), Some("JPY"));

        approx_eq(eval.line_results[&3].value, 9.2, 1e-9);
        assert_eq!(eval.line_results[&3].unit_or_currency.as_deref(), Some("EUR"));

        approx_eq(eval.line_results[&4].value, 100.0, 1e-9);
        assert_eq!(eval.line_results[&4].unit_or_currency.as_deref(), Some("USD"));

        // Variable stores numeric value without unit
        approx_eq(eval.variables["budget"], 92.0, 1e-9);
        approx_eq(eval.line_results[&6].value, 184.0, 1e-9);
        assert_eq!(eval.line_results[&6].unit_or_currency, None);
    }

    #[test]
    fn measurement_conversions_all_five_categories() {
        let ctx = MathContext::default();
        let note = "\
math
10 km to miles =
10 in to cm =
100 sqm to sqft =
10 tsubo to sqm =
10 坪 in m² =
10 pyeong to tsubo =
1 acre to rood =
1 township to section =
1 us gal to l =
1 uk gal to l =
1 kg to lb =
1 short ton to lb =
1 long ton to lb =
1 tonne to kg =
100 °C to °F =
32 F in C =
0 C to K =
";
        let eval = evaluate_math_note(note, &ctx);
        approx_eq(eval.line_results[&1].value, 6.213_711_922, 1e-5);
        assert_eq!(eval.line_results[&1].unit_or_currency.as_deref(), Some("mi"));

        approx_eq(eval.line_results[&2].value, 25.4, 1e-9);
        approx_eq(eval.line_results[&3].value, 1076.391_041_67, 1e-4);
        approx_eq(eval.line_results[&4].value, 33.057_851_24, 1e-5);
        approx_eq(eval.line_results[&5].value, 33.057_851_24, 1e-5);
        approx_eq(eval.line_results[&6].value, 10.0, 1e-9);
        approx_eq(eval.line_results[&7].value, 4.0, 1e-9);
        approx_eq(eval.line_results[&8].value, 36.0, 1e-9);
        approx_eq(eval.line_results[&9].value, 3.785_411_784, 1e-6);
        approx_eq(eval.line_results[&10].value, 4.546_09, 1e-6);
        approx_eq(eval.line_results[&11].value, 2.204_622_62, 1e-5);
        approx_eq(eval.line_results[&12].value, 2000.0, 1e-6);
        approx_eq(eval.line_results[&13].value, 2240.0, 1e-6);
        approx_eq(eval.line_results[&14].value, 1000.0, 1e-9);
        approx_eq(eval.line_results[&15].value, 212.0, 1e-9);
        assert_eq!(eval.line_results[&15].unit_or_currency.as_deref(), Some("°F"));
        approx_eq(eval.line_results[&16].value, 0.0, 1e-9);
        approx_eq(eval.line_results[&17].value, 273.15, 1e-9);
    }

    #[test]
    fn edge_cases_all_currency_symbols_negative_temps_custom_ans_and_unit_var_collision() {
        let mut settings = Settings::default();
        settings.math_ans_keyword = "prev".into();
        let ctx = MathContext::from_settings(&settings, &BTreeMap::new());

        let note = "\
math
m: 5
10 km to m =
m * 3 =
prev + 10 =
-40°C to °F =
1000 µg to mg =
1 st to lb =
1 uk pt to ml =
1 us pt to ml =
price: 50
$price =
$price to JPY =
";
        let eval = evaluate_math_note(note, &ctx);
        approx_eq(eval.line_results[&2].value, 10_000.0, 1e-9);
        assert_eq!(eval.line_results[&2].unit_or_currency.as_deref(), Some("m"));
        approx_eq(eval.line_results[&3].value, 15.0, 1e-9);
        approx_eq(eval.line_results[&4].value, 25.0, 1e-9);
        approx_eq(eval.line_results[&5].value, -40.0, 1e-9);
        approx_eq(eval.line_results[&6].value, 1.0, 1e-9);
        approx_eq(eval.line_results[&7].value, 14.0, 1e-6);
        approx_eq(eval.line_results[&8].value, 568.261_25, 1e-4);
        approx_eq(eval.line_results[&9].value, 473.176_473, 1e-4);
        approx_eq(eval.line_results[&11].value, 46.0, 1e-9);
        approx_eq(eval.line_results[&12].value, 7750.0, 1e-9);

        // Verify every supported currency symbol converts cleanly to USD.
        let symbols = [
            "$", "€", "£", "¥", "₹", "₽", "₩", "₺", "₫", "฿", "₴", "₦", "₲", "₵", "₡", "₭", "₾",
            "₱", "₪", "₸",
        ];
        for sym in symbols {
            let line = format!("{sym}100 to USD =");
            let res = evaluate_single_line(0, &line, &BTreeMap::new(), None, 0.0, &ctx);
            assert!(
                res.is_some(),
                "currency symbol {sym} failed conversion in `{line}`"
            );
            assert_eq!(res.unwrap().unit_or_currency.as_deref(), Some("USD"));
        }

        // Division by zero and invalid domain return None without panicking.
        assert!(evaluate_single_line(0, "10 / 0 =", &BTreeMap::new(), None, 0.0, &ctx).is_none());
        assert!(evaluate_single_line(0, "sqrt(-4) =", &BTreeMap::new(), None, 0.0, &ctx).is_none());
        assert!(evaluate_single_line(0, "log(0) =", &BTreeMap::new(), None, 0.0, &ctx).is_none());
        assert!(evaluate_single_line(0, "(-3)! =", &BTreeMap::new(), None, 0.0, &ctx).is_none());
        assert!(evaluate_single_line(0, "$日本語 =", &BTreeMap::new(), None, 0.0, &ctx).is_none());
    }
}
