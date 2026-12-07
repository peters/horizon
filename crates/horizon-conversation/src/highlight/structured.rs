//! Single-pass lexers for structured data and markup languages: JSON, TOML,
//! YAML, and Markdown.

use crate::model::TokenClass;

use super::{TokenSink, is_ident_continue, is_ident_start, scan_number, scan_quoted_string};

pub(crate) fn tokenize_json(code: &str, sink: &mut TokenSink) {
    let bytes = code.as_bytes();
    let mut i = 0;

    while i < bytes.len() && !sink.is_full() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b >= 0x80 {
            i = next_char_boundary(code, i);
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let end = scan_to_eol(bytes, i + 2);
            sink.push(i, end, TokenClass::Comment, code);
            i = end;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let end = scan_block_comment(bytes, i + 2);
            sink.push(i, end, TokenClass::Comment, code);
            i = end;
            continue;
        }
        if b == b'"' {
            let end = scan_quoted_string(bytes, i, b'"', false);
            let next = skip_ws(bytes, end);
            let class = if bytes.get(next) == Some(&b':') {
                TokenClass::Type
            } else {
                TokenClass::String
            };
            sink.push(i, end, class, code);
            i = end;
            continue;
        }
        if b.is_ascii_digit() || (b == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let num_start = if b == b'-' { i + 1 } else { i };
            let end = scan_number(bytes, num_start);
            sink.push(i, end, TokenClass::Number, code);
            i = end;
            continue;
        }
        if is_ident_start(b) {
            let end = scan_ident(bytes, i);
            let word = &code[i..end];
            if matches!(word, "true" | "false" | "null") {
                sink.push(i, end, TokenClass::Keyword, code);
            }
            i = end;
            continue;
        }
        if matches!(b, b'{' | b'}' | b'[' | b']' | b':' | b',') {
            sink.push(i, i + 1, TokenClass::Punctuation, code);
            i += 1;
            continue;
        }
        i += 1;
    }
}

pub(crate) fn tokenize_toml(code: &str, sink: &mut TokenSink) {
    let bytes = code.as_bytes();
    let mut offset = 0;

    for raw_line in code.split_inclusive('\n') {
        if sink.is_full() {
            break;
        }
        let line_len = raw_line.trim_end_matches(['\r', '\n']).len();
        let line_end = offset + line_len;
        tokenize_toml_line(code, bytes, offset, line_end, sink);
        offset += raw_line.len();
    }
}

fn tokenize_toml_line(code: &str, bytes: &[u8], start: usize, line_end: usize, sink: &mut TokenSink) {
    let mut i = skip_inline_ws(bytes, start, line_end);
    if i >= line_end {
        return;
    }

    if bytes[i] == b'#' {
        sink.push(i, line_end, TokenClass::Comment, code);
        return;
    }

    if bytes[i] == b'[' {
        let double = bytes.get(i + 1) == Some(&b'[');
        let open_end = if double { i + 2 } else { i + 1 };
        sink.push(i, open_end, TokenClass::Punctuation, code);
        let close_pos = find_closing_bracket(bytes, open_end, line_end);
        if close_pos > open_end {
            sink.push(open_end, close_pos, TokenClass::Type, code);
        }
        let mut rest = close_pos;
        if bytes.get(rest) == Some(&b']') {
            let close_end = if double && bytes.get(rest + 1) == Some(&b']') {
                rest + 2
            } else {
                rest + 1
            };
            sink.push(rest, close_end, TokenClass::Punctuation, code);
            rest = close_end;
        }
        let rest = skip_inline_ws(bytes, rest, line_end);
        if rest < line_end && bytes[rest] == b'#' {
            sink.push(rest, line_end, TokenClass::Comment, code);
        }
        return;
    }

    // Key before `=`.
    if let Some(eq_pos) = find_byte_before_comment(bytes, i, line_end, b'=') {
        let key_end = trim_end_ws(bytes, i, eq_pos);
        if key_end > i {
            sink.push(i, key_end, TokenClass::Type, code);
        }
        sink.push(eq_pos, eq_pos + 1, TokenClass::Punctuation, code);
        i = eq_pos + 1;
    }

    tokenize_toml_values(code, bytes, i, line_end, sink);
}

fn tokenize_toml_values(code: &str, bytes: &[u8], mut i: usize, line_end: usize, sink: &mut TokenSink) {
    while i < line_end && !sink.is_full() {
        let b = bytes[i];
        if b == b' ' || b == b'\t' {
            i += 1;
            continue;
        }
        if b >= 0x80 {
            i = next_char_boundary(code, i);
            continue;
        }
        if b == b'#' {
            sink.push(i, line_end, TokenClass::Comment, code);
            return;
        }
        if b == b'"' || b == b'\'' {
            let end = scan_quoted_string(&bytes[..line_end], i, b, false);
            sink.push(i, end, TokenClass::String, code);
            i = end;
            continue;
        }
        if b.is_ascii_digit() || ((b == b'-' || b == b'+') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let num_start = if b == b'-' || b == b'+' { i + 1 } else { i };
            let end = scan_number(&bytes[..line_end], num_start);
            sink.push(i, end, TokenClass::Number, code);
            i = end;
            continue;
        }
        if is_ident_start(b) {
            let end = scan_ident(&bytes[..line_end], i);
            let word = &code[i..end];
            if matches!(word, "true" | "false" | "inf" | "nan") {
                sink.push(i, end, TokenClass::Keyword, code);
            }
            i = end;
            continue;
        }
        if matches!(b, b'[' | b']' | b'{' | b'}' | b',' | b'=' | b'.') {
            sink.push(i, i + 1, TokenClass::Punctuation, code);
        }
        i += 1;
    }
}

pub(crate) fn tokenize_yaml(code: &str, sink: &mut TokenSink) {
    let bytes = code.as_bytes();
    let mut offset = 0;

    for raw_line in code.split_inclusive('\n') {
        if sink.is_full() {
            break;
        }
        let line_len = raw_line.trim_end_matches(['\r', '\n']).len();
        let line_end = offset + line_len;
        tokenize_yaml_line(code, bytes, offset, line_end, sink);
        offset += raw_line.len();
    }
}

fn tokenize_yaml_line(code: &str, bytes: &[u8], start: usize, line_end: usize, sink: &mut TokenSink) {
    let mut i = skip_inline_ws(bytes, start, line_end);
    if i >= line_end {
        return;
    }
    if bytes[i] == b'#' {
        sink.push(i, line_end, TokenClass::Comment, code);
        return;
    }
    let trimmed = &code[i..line_end];
    if trimmed == "---" || trimmed == "..." {
        sink.push(i, line_end, TokenClass::Punctuation, code);
        return;
    }
    if bytes[i] == b'-' && bytes.get(i + 1).is_none_or(|&b| b == b' ' || b == b'\t') {
        sink.push(i, i + 1, TokenClass::Punctuation, code);
        i = skip_inline_ws(bytes, i + 1, line_end);
    }

    if let Some(colon_pos) = find_yaml_colon(bytes, i, line_end) {
        let key_end = trim_end_ws(bytes, i, colon_pos);
        if key_end > i {
            sink.push(i, key_end, TokenClass::Type, code);
        }
        sink.push(colon_pos, colon_pos + 1, TokenClass::Punctuation, code);
        i = colon_pos + 1;
    }

    tokenize_yaml_values(code, bytes, i, line_end, sink);
}

fn tokenize_yaml_values(code: &str, bytes: &[u8], mut i: usize, line_end: usize, sink: &mut TokenSink) {
    while i < line_end && !sink.is_full() {
        let b = bytes[i];
        if b == b' ' || b == b'\t' {
            i += 1;
            continue;
        }
        if b >= 0x80 {
            i = next_char_boundary(code, i);
            continue;
        }
        if b == b'#' && (i == 0 || bytes[i - 1] == b' ' || bytes[i - 1] == b'\t') {
            sink.push(i, line_end, TokenClass::Comment, code);
            return;
        }
        if b == b'"' || b == b'\'' {
            let end = scan_quoted_string(&bytes[..line_end], i, b, false);
            sink.push(i, end, TokenClass::String, code);
            i = end;
            continue;
        }
        if matches!(b, b'&' | b'*' | b'!') {
            let mut end = i + 1;
            while end < line_end && !bytes[end].is_ascii_whitespace() && bytes[end] != b',' {
                end += 1;
            }
            sink.push(i, end, TokenClass::Function, code);
            i = end;
            continue;
        }
        if b.is_ascii_digit() || (b == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let num_start = if b == b'-' { i + 1 } else { i };
            let end = scan_number(&bytes[..line_end], num_start);
            sink.push(i, end, TokenClass::Number, code);
            i = end;
            continue;
        }
        if is_ident_start(b) {
            let end = scan_ident(&bytes[..line_end], i);
            let word = &code[i..end];
            if matches!(
                word,
                "true" | "false" | "null" | "yes" | "no" | "True" | "False" | "Null"
            ) {
                sink.push(i, end, TokenClass::Keyword, code);
            }
            i = end;
            continue;
        }
        if matches!(b, b'[' | b']' | b'{' | b'}' | b',' | b':' | b'|' | b'>') {
            sink.push(i, i + 1, TokenClass::Punctuation, code);
        }
        i += 1;
    }
}

pub(crate) fn tokenize_markdown(code: &str, sink: &mut TokenSink) {
    let bytes = code.as_bytes();
    let mut offset = 0;
    let mut in_fence = false;

    for raw_line in code.split_inclusive('\n') {
        if sink.is_full() {
            break;
        }
        let line_len = raw_line.trim_end_matches(['\r', '\n']).len();
        let line_end = offset + line_len;
        let trimmed_start = skip_inline_ws(bytes, offset, line_end);
        let trimmed = &code[trimmed_start..line_end];

        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            sink.push(trimmed_start, line_end, TokenClass::String, code);
            in_fence = !in_fence;
            offset += raw_line.len();
            continue;
        }
        if in_fence {
            if line_end > offset {
                sink.push(offset, line_end, TokenClass::String, code);
            }
            offset += raw_line.len();
            continue;
        }
        if trimmed.starts_with('#') {
            sink.push(trimmed_start, line_end, TokenClass::Keyword, code);
            offset += raw_line.len();
            continue;
        }
        tokenize_markdown_inline(code, bytes, trimmed_start, line_end, sink);
        offset += raw_line.len();
    }
}

fn tokenize_markdown_inline(code: &str, bytes: &[u8], mut i: usize, line_end: usize, sink: &mut TokenSink) {
    if i < line_end && matches!(bytes[i], b'>' | b'-' | b'*' | b'+') && bytes.get(i + 1) == Some(&b' ') {
        sink.push(i, i + 1, TokenClass::Punctuation, code);
        i += 2;
    }

    let mut no_more_star = false;
    let mut no_more_underscore = false;

    while i < line_end && !sink.is_full() {
        let b = bytes[i];
        if b >= 0x80 {
            i = next_char_boundary(code, i);
            continue;
        }
        if b == b'`' {
            let mut end = i + 1;
            while end < line_end && bytes[end] != b'`' {
                end += 1;
            }
            if end < line_end {
                end += 1;
            }
            sink.push(i, end, TokenClass::String, code);
            i = end;
            continue;
        }
        if b == b'[' || b == b']' || b == b'(' || b == b')' {
            sink.push(i, i + 1, TokenClass::Punctuation, code);
            i += 1;
            continue;
        }
        if ((b == b'*' && !no_more_star) || (b == b'_' && !no_more_underscore)) && bytes.get(i + 1) == Some(&b) {
            let mut end = i + 2;
            while end + 1 < line_end && !(bytes[end] == b && bytes[end + 1] == b) {
                end += 1;
            }
            if end + 1 < line_end {
                end += 2;
                sink.push(i, end, TokenClass::Type, code);
                i = end;
                continue;
            }
            if b == b'*' {
                no_more_star = true;
            } else {
                no_more_underscore = true;
            }
        }
        i += 1;
    }
}

fn scan_ident(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while bytes.get(i).is_some_and(|&b| is_ident_continue(b)) {
        i += 1;
    }
    i
}

fn scan_to_eol(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while let Some(&b) = bytes.get(i) {
        if b == b'\n' || b == b'\r' {
            break;
        }
        i += 1;
    }
    i
}

fn scan_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'*') && bytes.get(i + 1) == Some(&b'/') {
            return i + 2;
        }
        i += 1;
    }
    bytes.len()
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

fn skip_inline_ws(bytes: &[u8], mut i: usize, end: usize) -> usize {
    while i < end && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    i
}

fn trim_end_ws(bytes: &[u8], start: usize, mut end: usize) -> usize {
    while end > start && (bytes[end - 1] == b' ' || bytes[end - 1] == b'\t') {
        end -= 1;
    }
    end
}

fn find_closing_bracket(bytes: &[u8], start: usize, end: usize) -> usize {
    let mut i = start;
    while i < end && bytes[i] != b']' {
        i += 1;
    }
    i
}

fn find_byte_before_comment(bytes: &[u8], start: usize, end: usize, target: u8) -> Option<usize> {
    let mut i = start;
    let mut in_quote = None;
    while i < end {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            in_quote = Some(b);
        } else if b == b'#' {
            return None;
        } else if b == target {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_yaml_colon(bytes: &[u8], start: usize, end: usize) -> Option<usize> {
    let mut i = start;
    let mut in_quote = None;
    while i < end {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            in_quote = Some(b);
        } else if b == b'#' && (i == start || bytes[i - 1] == b' ' || bytes[i - 1] == b'\t') {
            return None;
        } else if b == b':' && (i + 1 == end || bytes[i + 1] == b' ' || bytes[i + 1] == b'\t') {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn next_char_boundary(code: &str, mut i: usize) -> usize {
    i += 1;
    while i < code.len() && !code.is_char_boundary(i) {
        i += 1;
    }
    i
}
