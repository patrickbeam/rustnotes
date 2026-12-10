use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Plain,
    Keyword,
    TypeName,
    StringLit,
    Number,
    Comment,
    Function,
    Operator,
    Punctuation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeToken {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lang {
    Rust,
    Python,
    JsTs,
    Go,
    CCpp,
    JavaLike,
    Sql,
    Shell,
    Json,
    Generic,
}

fn classify_language(language: &str) -> Lang {
    match language.trim().to_ascii_lowercase().as_str() {
        "rs" | "rust" => Lang::Rust,
        "py" | "python" => Lang::Python,
        "js" | "javascript" | "jsx" | "ts" | "typescript" | "tsx" => Lang::JsTs,
        "go" | "golang" => Lang::Go,
        "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "c++" => Lang::CCpp,
        "java" | "cs" | "csharp" | "swift" | "kt" | "kotlin" => Lang::JavaLike,
        "sql" => Lang::Sql,
        "sh" | "bash" | "zsh" | "shell" | "yaml" | "yml" | "toml" | "rb" | "ruby" => Lang::Shell,
        "json" => Lang::Json,
        _ => Lang::Generic,
    }
}

fn is_keyword(word: &str, lang: Lang) -> bool {
    match lang {
        Lang::Rust => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "const"
                | "continue"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "false"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "self"
                | "Self"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "true"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        Lang::Python => matches!(
            word,
            "False"
                | "None"
                | "True"
                | "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "try"
                | "while"
                | "with"
                | "yield"
                | "match"
                | "case"
        ),
        Lang::JsTs => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "debugger"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "false"
                | "finally"
                | "for"
                | "from"
                | "function"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "instanceof"
                | "interface"
                | "let"
                | "new"
                | "null"
                | "of"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "return"
                | "static"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "type"
                | "typeof"
                | "undefined"
                | "var"
                | "void"
                | "while"
                | "yield"
        ),
        Lang::Go => matches!(
            word,
            "break"
                | "case"
                | "chan"
                | "const"
                | "continue"
                | "default"
                | "defer"
                | "else"
                | "fallthrough"
                | "false"
                | "for"
                | "func"
                | "go"
                | "goto"
                | "if"
                | "import"
                | "interface"
                | "iota"
                | "map"
                | "nil"
                | "package"
                | "range"
                | "return"
                | "select"
                | "struct"
                | "switch"
                | "true"
                | "type"
                | "var"
        ),
        Lang::CCpp => matches!(
            word,
            "auto"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "constexpr"
                | "continue"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "extern"
                | "false"
                | "for"
                | "goto"
                | "if"
                | "inline"
                | "namespace"
                | "new"
                | "nullptr"
                | "override"
                | "private"
                | "protected"
                | "public"
                | "return"
                | "sizeof"
                | "static"
                | "struct"
                | "switch"
                | "template"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "typedef"
                | "typename"
                | "union"
                | "using"
                | "virtual"
                | "volatile"
                | "while"
        ),
        Lang::JavaLike => matches!(
            word,
            "abstract"
                | "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "default"
                | "do"
                | "else"
                | "enum"
                | "extends"
                | "false"
                | "final"
                | "finally"
                | "for"
                | "fun"
                | "func"
                | "guard"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "interface"
                | "let"
                | "new"
                | "nil"
                | "null"
                | "override"
                | "package"
                | "private"
                | "protected"
                | "protocol"
                | "public"
                | "return"
                | "self"
                | "static"
                | "struct"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "val"
                | "var"
                | "void"
                | "when"
                | "while"
        ),
        Lang::Sql => {
            let up = word.to_ascii_uppercase();
            matches!(
                up.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "CREATE"
                    | "TABLE"
                    | "DROP"
                    | "ALTER"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "OUTER"
                    | "ON"
                    | "AS"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "NULL"
                    | "IS"
                    | "IN"
                    | "ORDER"
                    | "BY"
                    | "GROUP"
                    | "HAVING"
                    | "LIMIT"
                    | "OFFSET"
                    | "DISTINCT"
                    | "UNION"
                    | "CASE"
                    | "WHEN"
                    | "THEN"
                    | "ELSE"
                    | "END"
                    | "PRIMARY"
                    | "KEY"
                    | "TRUE"
                    | "FALSE"
            )
        }
        Lang::Shell => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "in"
                | "do"
                | "done"
                | "while"
                | "until"
                | "case"
                | "esac"
                | "function"
                | "return"
                | "exit"
                | "local"
                | "export"
                | "true"
                | "false"
        ),
        Lang::Json => matches!(word, "true" | "false" | "null"),
        Lang::Generic => matches!(
            word,
            "if" | "else"
                | "for"
                | "while"
                | "return"
                | "fn"
                | "func"
                | "function"
                | "def"
                | "let"
                | "const"
                | "var"
                | "class"
                | "struct"
                | "enum"
                | "true"
                | "false"
                | "null"
                | "nil"
                | "import"
                | "export"
        ),
    }
}

fn is_builtin_type(word: &str, lang: Lang) -> bool {
    match lang {
        Lang::Rust => matches!(
            word,
            "bool"
                | "char"
                | "str"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "f32"
                | "f64"
                | "String"
                | "Vec"
                | "Option"
                | "Result"
                | "Box"
        ),
        Lang::Python => matches!(
            word,
            "int" | "float" | "str" | "bool" | "list" | "dict" | "set" | "tuple" | "bytes" | "object"
        ),
        Lang::JsTs => matches!(
            word,
            "string"
                | "number"
                | "boolean"
                | "any"
                | "unknown"
                | "never"
                | "bigint"
                | "symbol"
                | "object"
                | "Array"
                | "Promise"
                | "Map"
                | "Set"
        ),
        Lang::Go => matches!(
            word,
            "bool"
                | "byte"
                | "rune"
                | "string"
                | "error"
                | "int"
                | "int8"
                | "int16"
                | "int32"
                | "int64"
                | "uint"
                | "uint8"
                | "uint16"
                | "uint32"
                | "uint64"
                | "uintptr"
                | "float32"
                | "float64"
                | "any"
        ),
        Lang::CCpp => matches!(
            word,
            "void"
                | "bool"
                | "char"
                | "short"
                | "int"
                | "long"
                | "float"
                | "double"
                | "signed"
                | "unsigned"
                | "size_t"
                | "uint8_t"
                | "uint16_t"
                | "uint32_t"
                | "uint64_t"
                | "int8_t"
                | "int16_t"
                | "int32_t"
                | "int64_t"
        ),
        Lang::JavaLike => matches!(
            word,
            "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "String" | "Int" | "Bool"
        ),
        Lang::Sql => {
            let up = word.to_ascii_uppercase();
            matches!(
                up.as_str(),
                "INT" | "INTEGER" | "BIGINT" | "TEXT" | "VARCHAR" | "BOOLEAN" | "REAL" | "FLOAT" | "BLOB" | "TIMESTAMP" | "DATE"
            )
        }
        _ => false,
    }
}

fn looks_pascal_case(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase() && chars.any(|c| c.is_ascii_lowercase())
}

fn push_token(out: &mut Vec<CodeToken>, range: Range<usize>, kind: TokenKind) {
    if range.is_empty() {
        return;
    }
    if kind == TokenKind::Plain {
        if let Some(last) = out.last_mut() {
            if last.kind == TokenKind::Plain && last.range.end == range.start {
                last.range.end = range.end;
                return;
            }
        }
    }
    out.push(CodeToken { range, kind });
}

fn scan_quoted_string(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn scan_rust_char_literal(bytes: &[u8], start: usize) -> Option<usize> {
    if start + 2 >= bytes.len() {
        return None;
    }
    let mut i = start + 1;
    if bytes[i] == b'\\' {
        i += 1;
        if i >= bytes.len() {
            return None;
        }
        if bytes[i] == b'u' && bytes.get(i + 1) == Some(&b'{') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'}' {
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            i += 1;
        } else if bytes[i] == b'x' {
            i = (i + 3).min(bytes.len());
        } else {
            i += 1;
        }
        if bytes.get(i) == Some(&b'\'') {
            return Some(i + 1);
        }
        None
    } else {
        // Scan one UTF-8 scalar
        let rest = std::str::from_utf8(&bytes[i..]).ok()?;
        let ch = rest.chars().next()?;
        let after = i + ch.len_utf8();
        if bytes.get(after) == Some(&b'\'') {
            Some(after + 1)
        } else {
            None
        }
    }
}

fn is_operator_byte(b: u8) -> bool {
    matches!(
        b,
        b'+' | b'-' | b'*' | b'/' | b'%' | b'=' | b'!' | b'<' | b'>' | b'&' | b'|' | b'^' | b'~' | b'?' | b':'
    )
}

fn is_punctuation_byte(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b';' | b'.' | b'@' | b'#')
}

pub fn tokenize_line(line: &str, language: &str) -> Vec<CodeToken> {
    if line.is_empty() {
        return Vec::new();
    }

    let lang = classify_language(language);
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;

    let hash_comments = matches!(lang, Lang::Python | Lang::Shell);
    let dash_comments = matches!(lang, Lang::Sql);
    let slash_comments = !matches!(lang, Lang::Python | Lang::Shell | Lang::Sql | Lang::Json);
    let backtick_strings = matches!(lang, Lang::JsTs | Lang::Go | Lang::Shell);

    while i < len {
        let b = bytes[i];

        if b.is_ascii_whitespace() {
            let start = i;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            push_token(&mut out, start..i, TokenKind::Plain);
            continue;
        }

        // Line comments
        if hash_comments && b == b'#' {
            push_token(&mut out, i..len, TokenKind::Comment);
            break;
        }
        if dash_comments && b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            push_token(&mut out, i..len, TokenKind::Comment);
            break;
        }
        if slash_comments && b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            push_token(&mut out, i..len, TokenKind::Comment);
            break;
        }
        if slash_comments && b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < len { i + 2 } else { len };
            push_token(&mut out, start..i, TokenKind::Comment);
            continue;
        }

        // String literals
        if b == b'"' {
            let end = scan_quoted_string(bytes, i, b'"');
            push_token(&mut out, i..end, TokenKind::StringLit);
            i = end;
            continue;
        }
        if b == b'\'' {
            if lang == Lang::Rust {
                if let Some(end) = scan_rust_char_literal(bytes, i) {
                    push_token(&mut out, i..end, TokenKind::StringLit);
                    i = end;
                    continue;
                }
                // Rust lifetime like `'a` or `'static`
                let start = i;
                i += 1;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                push_token(&mut out, start..i, TokenKind::TypeName);
                continue;
            } else {
                let end = scan_quoted_string(bytes, i, b'\'');
                push_token(&mut out, i..end, TokenKind::StringLit);
                i = end;
                continue;
            }
        }
        if backtick_strings && b == b'`' {
            let end = scan_quoted_string(bytes, i, b'`');
            push_token(&mut out, i..end, TokenKind::StringLit);
            i = end;
            continue;
        }

        // Numbers
        if b.is_ascii_digit() {
            let start = i;
            if b == b'0' && matches!(bytes.get(i + 1), Some(b'x' | b'X' | b'b' | b'B' | b'o' | b'O')) {
                i += 2;
                while i < len && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
            } else {
                while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                if i < len && bytes[i] == b'.' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                    while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
                if i < len && matches!(bytes[i], b'e' | b'E') {
                    let mut j = i + 1;
                    if j < len && matches!(bytes[j], b'+' | b'-') {
                        j += 1;
                    }
                    if j < len && bytes[j].is_ascii_digit() {
                        i = j;
                        while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                            i += 1;
                        }
                    }
                }
            }
            // Optional numeric suffix (e.g., u32, f64, usize, L)
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            push_token(&mut out, start..i, TokenKind::Number);
            continue;
        }

        // Identifiers
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            let mut lookahead = i;
            while lookahead < len && bytes[lookahead].is_ascii_whitespace() {
                lookahead += 1;
            }
            let is_call = bytes.get(lookahead) == Some(&b'(')
                || (lang == Lang::Rust && bytes.get(i) == Some(&b'!'));

            let kind = if is_keyword(word, lang) {
                TokenKind::Keyword
            } else if is_builtin_type(word, lang) || (lang != Lang::Sql && looks_pascal_case(word)) {
                TokenKind::TypeName
            } else if is_call {
                TokenKind::Function
            } else {
                TokenKind::Plain
            };
            push_token(&mut out, start..i, kind);
            continue;
        }

        if is_operator_byte(b) {
            let start = i;
            while i < len && is_operator_byte(bytes[i]) {
                if slash_comments && bytes[i] == b'/' && matches!(bytes.get(i + 1), Some(b'/' | b'*')) {
                    break;
                }
                if dash_comments && bytes[i] == b'-' && bytes.get(i + 1) == Some(&b'-') {
                    break;
                }
                i += 1;
            }
            if i == start {
                i += 1;
            }
            push_token(&mut out, start..i, TokenKind::Operator);
            continue;
        }

        if is_punctuation_byte(b) {
            push_token(&mut out, i..i + 1, TokenKind::Punctuation);
            i += 1;
            continue;
        }

        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        push_token(&mut out, i..i + ch_len, TokenKind::Plain);
        i += ch_len;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token_pairs<'a>(line: &'a str, lang: &str) -> Vec<(&'a str, TokenKind)> {
        tokenize_line(line, lang)
            .into_iter()
            .map(|t| (&line[t.range], t.kind))
            .collect()
    }

    #[test]
    fn tokenizes_rust_line_with_keywords_types_functions_strings_numbers_and_comments() {
        let line = r#"pub fn greet(name: &String) -> usize { println!("hi {}", 42); // ok }"#;
        let pairs = token_pairs(line, "rust");

        assert!(pairs.contains(&("pub", TokenKind::Keyword)));
        assert!(pairs.contains(&("fn", TokenKind::Keyword)));
        assert!(pairs.contains(&("greet", TokenKind::Function)));
        assert!(pairs.contains(&("String", TokenKind::TypeName)));
        assert!(pairs.contains(&("usize", TokenKind::TypeName)));
        assert!(pairs.contains(&("println", TokenKind::Function)));
        assert!(pairs.contains(&(r#""hi {}""#, TokenKind::StringLit)));
        assert!(pairs.contains(&("42", TokenKind::Number)));
        assert!(pairs.contains(&("// ok }", TokenKind::Comment)));
        assert!(pairs.contains(&("->", TokenKind::Operator)));
    }

    #[test]
    fn tokenizes_python_sql_and_js_and_covers_entire_line() {
        let py = "def calc(x): return x * 3.14 # pi";
        let py_tokens = tokenize_line(py, "python");
        assert_eq!(py_tokens.first().unwrap().range.start, 0);
        assert_eq!(py_tokens.last().unwrap().range.end, py.len());
        let py_pairs = token_pairs(py, "python");
        assert!(py_pairs.contains(&("def", TokenKind::Keyword)));
        assert!(py_pairs.contains(&("calc", TokenKind::Function)));
        assert!(py_pairs.contains(&("3.14", TokenKind::Number)));
        assert!(py_pairs.contains(&("# pi", TokenKind::Comment)));

        let sql = "SELECT id FROM users -- all";
        let sql_pairs = token_pairs(sql, "sql");
        assert!(sql_pairs.contains(&("SELECT", TokenKind::Keyword)));
        assert!(sql_pairs.contains(&("FROM", TokenKind::Keyword)));
        assert!(sql_pairs.contains(&("-- all", TokenKind::Comment)));

        let js = "const msg = `hello`;";
        let js_pairs = token_pairs(js, "ts");
        assert!(js_pairs.contains(&("const", TokenKind::Keyword)));
        assert!(js_pairs.contains(&("`hello`", TokenKind::StringLit)));
    }

    #[test]
    fn distinguishes_rust_char_literal_from_lifetime() {
        let line = "fn f<'a>(c: char) -> char { 'x' }";
        let pairs = token_pairs(line, "rs");
        assert!(pairs.contains(&("'a", TokenKind::TypeName)));
        assert!(pairs.contains(&("'x'", TokenKind::StringLit)));
    }
}
