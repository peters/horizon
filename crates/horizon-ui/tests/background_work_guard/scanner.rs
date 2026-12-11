//! Token-level Rust lexer for `background_work_guard`.
//!
//! Handles nested block comments, multi-line strings and raw strings, and
//! balanced `#[cfg(test)]` stripping (including comma-terminated struct
//! fields, enum variants, and match arms). `sites.rs` splits the tokens into
//! sites; `spawns.rs` and `wall_clock.rs` find the hits in each site.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TokenKind {
    Ident,
    Num,
    Str,
    Char,
    Lifetime,
    Punc,
}

#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub(crate) kind: TokenKind,
    pub(crate) text: String,
    pub(crate) line: usize,
}

pub(crate) fn lex(source: &str) -> Vec<Token> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
        } else if matches!(b, b' ' | b'\t' | b'\r') {
            i += 1;
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            skip_block_comment(bytes, &mut i, &mut line);
        } else if is_raw_string_or_ident_start(bytes, i) {
            lex_raw_or_ident(source, bytes, &mut i, &mut line, &mut tokens);
        } else if b == b'"' || (b == b'b' && i + 1 < len && bytes[i + 1] == b'"') {
            lex_quoted_string(source, bytes, &mut i, &mut line, &mut tokens);
        } else if b == b'\'' || (b == b'b' && i + 1 < len && bytes[i + 1] == b'\'') {
            lex_char_or_lifetime(source, bytes, &mut i, line, &mut tokens);
        } else if b.is_ascii_alphabetic() || b == b'_' {
            lex_ident(source, bytes, &mut i, line, &mut tokens);
        } else if b.is_ascii_digit() {
            lex_number(source, bytes, &mut i, line, &mut tokens);
        } else {
            lex_punct(source, bytes, &mut i, line, &mut tokens);
        }
    }
    tokens
}

fn skip_block_comment(bytes: &[u8], i: &mut usize, line: &mut usize) {
    let len = bytes.len();
    let mut depth = 1usize;
    *i += 2;
    while *i < len && depth > 0 {
        if bytes[*i] == b'\n' {
            *line += 1;
            *i += 1;
        } else if *i + 1 < len && bytes[*i] == b'/' && bytes[*i + 1] == b'*' {
            depth += 1;
            *i += 2;
        } else if *i + 1 < len && bytes[*i] == b'*' && bytes[*i + 1] == b'/' {
            depth -= 1;
            *i += 2;
        } else {
            *i += 1;
        }
    }
}

fn is_raw_string_or_ident_start(bytes: &[u8], i: usize) -> bool {
    let len = bytes.len();
    (bytes[i] == b'b' && i + 2 < len && bytes[i + 1] == b'r' && matches!(bytes[i + 2], b'#' | b'"'))
        || (bytes[i] == b'r' && i + 1 < len && matches!(bytes[i + 1], b'#' | b'"'))
}

fn lex_raw_or_ident(source: &str, bytes: &[u8], i: &mut usize, line: &mut usize, tokens: &mut Vec<Token>) {
    let len = bytes.len();
    let start = *i;
    let is_byte = bytes[start] == b'b';
    let mut j = start + if is_byte { 2 } else { 1 };
    let mut hashes = 0usize;
    while j < len && bytes[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if j < len && bytes[j] == b'"' {
        let start_line = *line;
        j += 1;
        let mut end_tok = String::with_capacity(hashes + 1);
        end_tok.push('"');
        for _ in 0..hashes {
            end_tok.push('#');
        }
        if let Some(rel) = source[j..].find(&end_tok) {
            *line += source[j..j + rel].bytes().filter(|&c| c == b'\n').count();
            *i = j + rel + end_tok.len();
        } else {
            *line += source[j..].bytes().filter(|&c| c == b'\n').count();
            *i = len;
        }
        tokens.push(Token {
            kind: TokenKind::Str,
            text: source[start..*i].to_owned(),
            line: start_line,
        });
        return;
    }
    if !is_byte && hashes == 1 && j < len && (bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
        let mut k = j;
        while k < len && (bytes[k].is_ascii_alphanumeric() || bytes[k] == b'_') {
            k += 1;
        }
        tokens.push(Token {
            kind: TokenKind::Ident,
            text: source[start..k].to_owned(),
            line: *line,
        });
        *i = k;
        return;
    }
    lex_ident(source, bytes, i, *line, tokens);
}

fn lex_quoted_string(source: &str, bytes: &[u8], i: &mut usize, line: &mut usize, tokens: &mut Vec<Token>) {
    let len = bytes.len();
    let start = *i;
    let start_line = *line;
    if bytes[*i] == b'b' {
        *i += 1;
    }
    *i += 1;
    while *i < len {
        if bytes[*i] == b'\\' {
            if *i + 1 < len && bytes[*i + 1] == b'\n' {
                *line += 1;
            }
            *i = (*i + 2).min(len);
        } else if bytes[*i] == b'"' {
            *i += 1;
            break;
        } else {
            if bytes[*i] == b'\n' {
                *line += 1;
            }
            *i += 1;
        }
    }
    tokens.push(Token {
        kind: TokenKind::Str,
        text: source[start..*i].to_owned(),
        line: start_line,
    });
}

fn lex_char_or_lifetime(source: &str, bytes: &[u8], i: &mut usize, line: usize, tokens: &mut Vec<Token>) {
    let len = bytes.len();
    let is_byte = bytes[*i] == b'b';
    let q = *i + usize::from(is_byte);
    if q + 1 < len && bytes[q + 1] == b'\\' {
        let mut j = q + 2;
        while j < len && bytes[j] != b'\'' && bytes[j] != b'\n' && j - q < 14 {
            j += 1;
        }
        if j < len && bytes[j] == b'\'' {
            tokens.push(Token {
                kind: TokenKind::Char,
                text: String::from("''"),
                line,
            });
            *i = j + 1;
            return;
        }
    } else if q + 2 < len && bytes[q + 2] == b'\'' && bytes[q + 1] != b'\n' {
        tokens.push(Token {
            kind: TokenKind::Char,
            text: String::from("''"),
            line,
        });
        *i = q + 3;
        return;
    }
    if is_byte {
        tokens.push(Token {
            kind: TokenKind::Ident,
            text: String::from("b"),
            line,
        });
        *i += 1;
    } else {
        let start = *i;
        let mut j = start + 1;
        while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
            j += 1;
        }
        tokens.push(Token {
            kind: TokenKind::Lifetime,
            text: source[start..j].to_owned(),
            line,
        });
        *i = j;
    }
}

fn lex_ident(source: &str, bytes: &[u8], i: &mut usize, line: usize, tokens: &mut Vec<Token>) {
    let len = bytes.len();
    let start = *i;
    while *i < len && (bytes[*i].is_ascii_alphanumeric() || bytes[*i] == b'_') {
        *i += 1;
    }
    tokens.push(Token {
        kind: TokenKind::Ident,
        text: source[start..*i].to_owned(),
        line,
    });
}

fn lex_number(source: &str, bytes: &[u8], i: &mut usize, line: usize, tokens: &mut Vec<Token>) {
    let len = bytes.len();
    let start = *i;
    while *i < len && (bytes[*i].is_ascii_alphanumeric() || bytes[*i] == b'_') {
        *i += 1;
    }
    tokens.push(Token {
        kind: TokenKind::Num,
        text: source[start..*i].to_owned(),
        line,
    });
}

fn lex_punct(source: &str, bytes: &[u8], i: &mut usize, line: usize, tokens: &mut Vec<Token>) {
    let len = bytes.len();
    if *i + 2 <= len && bytes[*i].is_ascii() && bytes[*i + 1].is_ascii() {
        let two = &source[*i..*i + 2];
        if matches!(
            two,
            "::" | ">="
                | "<="
                | "=="
                | "!="
                | "=>"
                | "->"
                | "&&"
                | "||"
                | ".."
                | "+="
                | "-="
                | "*="
                | "/="
                | "<<"
                | ">>"
        ) {
            tokens.push(Token {
                kind: TokenKind::Punc,
                text: two.to_owned(),
                line,
            });
            *i += 2;
            return;
        }
    }
    let Some(ch) = source[*i..].chars().next() else {
        *i = len;
        return;
    };
    tokens.push(Token {
        kind: TokenKind::Punc,
        text: ch.to_string(),
        line,
    });
    *i += ch.len_utf8();
}

pub(crate) fn skip_delim(tokens: &[Token], mut idx: usize, open: &str, close: &str) -> usize {
    let mut depth = 0usize;
    while idx < tokens.len() {
        if tokens[idx].kind == TokenKind::Punc {
            if tokens[idx].text == open {
                depth += 1;
            } else if tokens[idx].text == close {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return idx + 1;
                }
            }
        }
        idx += 1;
    }
    idx
}

fn cfg_test_attr_end(tokens: &[Token], idx: usize) -> Option<usize> {
    if tokens[idx].text != "#" || idx + 1 >= tokens.len() || tokens[idx + 1].text != "[" {
        return None;
    }
    let end = skip_delim(tokens, idx + 1, "[", "]");
    let mut inner = String::new();
    for tok in &tokens[idx + 2..end.saturating_sub(1)] {
        inner.push_str(&tok.text);
    }
    if inner == "cfg(test)" {
        return Some(end);
    }
    if let Some(parts) = inner.strip_prefix("cfg(all(").and_then(|s| s.strip_suffix("))"))
        && parts.split(',').any(|part| part == "test")
    {
        return Some(end);
    }
    None
}

fn is_item_or_stmt_start(tokens: &[Token], start: usize) -> bool {
    let len = tokens.len();
    let mut scan = start;
    if scan < len && tokens[scan].text == "pub" {
        scan += 1;
        if scan < len && tokens[scan].text == "(" {
            scan = skip_delim(tokens, scan, "(", ")");
        }
    }
    while scan < len && matches!(tokens[scan].text.as_str(), "async" | "unsafe" | "default") {
        scan += 1;
    }
    if scan >= len || tokens[scan].kind != TokenKind::Ident {
        return false;
    }
    matches!(
        tokens[scan].text.as_str(),
        "fn" | "struct"
            | "enum"
            | "union"
            | "trait"
            | "impl"
            | "mod"
            | "type"
            | "use"
            | "const"
            | "static"
            | "extern"
            | "let"
            | "if"
            | "match"
            | "for"
            | "while"
            | "loop"
            | "return"
            | "break"
            | "continue"
    )
}

fn skip_cfg_test_target(tokens: &[Token], mut k: usize) -> usize {
    let len = tokens.len();
    while k < len && tokens[k].text == "#" && k + 1 < len && tokens[k + 1].text == "[" {
        k = skip_delim(tokens, k + 1, "[", "]");
    }
    let is_item = is_item_or_stmt_start(tokens, k);
    let (mut depth_b, mut depth_p, mut depth_k, mut depth_a) = (0usize, 0usize, 0usize, 0usize);

    while k < len {
        if tokens[k].kind == TokenKind::Punc {
            match tokens[k].text.as_str() {
                "{" => depth_b += 1,
                "}" => {
                    if depth_b == 0 {
                        break;
                    }
                    depth_b -= 1;
                    if depth_b == 0 && depth_p == 0 && depth_k == 0 {
                        k += 1;
                        if k < len && tokens[k].text == "else" {
                            continue;
                        }
                        if k < len && matches!(tokens[k].text.as_str(), ";" | ",") {
                            k += 1;
                        }
                        break;
                    }
                }
                "(" => depth_p += 1,
                ")" => {
                    if depth_p == 0 {
                        break;
                    }
                    depth_p -= 1;
                }
                "[" => depth_k += 1,
                "]" => {
                    if depth_k == 0 {
                        break;
                    }
                    depth_k -= 1;
                }
                "<" if !is_item => depth_a += 1,
                ">" if !is_item && depth_a > 0 => depth_a -= 1,
                ";" if depth_b == 0 && depth_p == 0 && depth_k == 0 => {
                    k += 1;
                    break;
                }
                "," if !is_item && depth_b == 0 && depth_p == 0 && depth_k == 0 && depth_a == 0 => {
                    k += 1;
                    break;
                }
                _ => {}
            }
        }
        k += 1;
    }
    k
}

pub(crate) fn strip_cfg_test(tokens: &[Token]) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0usize;
    while i < tokens.len() {
        if let Some(after_attr) = cfg_test_attr_end(tokens, i) {
            i = skip_cfg_test_target(tokens, after_attr);
            continue;
        }
        out.push(tokens[i].clone());
        i += 1;
    }
    out
}

pub(crate) fn production_tokens(source: &str) -> Vec<Token> {
    let tokens = lex(source);
    strip_cfg_test(&tokens)
}

pub(crate) fn uses_background_work(tokens: &[Token]) -> bool {
    tokens.iter().any(|tok| {
        tok.kind == TokenKind::Ident
            && matches!(
                tok.text.as_str(),
                "BackgroundWork" | "WorkSource" | "WorkTicket" | "PeriodicGate"
            )
    })
}
