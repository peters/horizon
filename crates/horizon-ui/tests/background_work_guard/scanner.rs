//! Token-level Rust source scanner for `background_work_guard`.
//!
//! Handles nested block comments, multi-line strings and raw strings, balanced
//! `#[cfg(test)]` stripping (including comma-terminated struct fields, enum
//! variants, and match arms), raw thread/runtime spawn detection across
//! newlines, and G3 wall-clock gate detection.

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

#[derive(Clone, Debug)]
pub(crate) struct WallClockFinding {
    pub(crate) fn_name: String,
    pub(crate) fn_line: usize,
    pub(crate) hit_line: usize,
    pub(crate) detail: &'static str,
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
            lex_quoted_string(bytes, &mut i, &mut line, &mut tokens);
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
            text: String::from("\"\""),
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

fn lex_quoted_string(bytes: &[u8], i: &mut usize, line: &mut usize, tokens: &mut Vec<Token>) {
    let len = bytes.len();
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
        text: String::from("\"\""),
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

fn scan_use_stmt_spawns(seg: &[Token], out: &mut Vec<usize>) {
    for j in 0..seg.len() {
        match seg[j].text.as_str() {
            "thread" => {
                if j + 2 < seg.len() && seg[j + 1].text == "::" {
                    if matches!(seg[j + 2].text.as_str(), "spawn" | "Builder" | "scope") {
                        out.push(seg[j + 2].line);
                    } else if seg[j + 2].text == "{" {
                        let end = skip_delim(seg, j + 2, "{", "}");
                        for tok in &seg[j + 3..end.saturating_sub(1)] {
                            if tok.kind == TokenKind::Ident
                                && matches!(tok.text.as_str(), "spawn" | "Builder" | "scope")
                            {
                                out.push(tok.line);
                            }
                        }
                    }
                } else if j + 2 < seg.len() && seg[j + 1].text == "as" {
                    out.push(seg[j].line);
                }
            }
            "tokio" => {
                let tail = &seg[j + 1..];
                let has_spawn = tail.iter().any(|t| {
                    t.kind == TokenKind::Ident
                        && matches!(t.text.as_str(), "spawn" | "spawn_blocking" | "spawn_local" | "Runtime")
                });
                let has_rt_builder =
                    tail.iter().any(|t| t.text == "runtime") && tail.iter().any(|t| t.text == "Builder");
                if has_spawn || has_rt_builder {
                    out.push(seg[j].line);
                }
            }
            "rayon"
                if seg[j + 1..].iter().any(|t| {
                    t.kind == TokenKind::Ident && matches!(t.text.as_str(), "spawn" | "scope" | "ThreadPoolBuilder")
                }) =>
            {
                out.push(seg[j].line);
            }
            "crossbeam"
                if seg[j + 1..]
                    .iter()
                    .any(|t| t.kind == TokenKind::Ident && t.text == "scope") =>
            {
                out.push(seg[j].line);
            }
            _ => {}
        }
    }
}

pub(crate) fn find_raw_spawns(tokens: &[Token]) -> Vec<usize> {
    let mut out = Vec::new();
    let len = tokens.len();
    let mut i = 0usize;

    while i < len {
        let tok = &tokens[i];
        if tok.kind == TokenKind::Ident && tok.text == "use" {
            let mut end = i + 1;
            while end < len && tokens[end].text != ";" {
                end += 1;
            }
            scan_use_stmt_spawns(&tokens[i..end], &mut out);
            i = (end + 1).min(len);
            continue;
        }
        if tok.kind == TokenKind::Ident && i + 2 < len && tokens[i + 1].text == "::" {
            match tok.text.as_str() {
                "thread" if matches!(tokens[i + 2].text.as_str(), "spawn" | "Builder" | "scope") => {
                    out.push(tok.line);
                    i += 3;
                    continue;
                }
                "tokio" if tokens[i + 2].text == "spawn" => {
                    out.push(tok.line);
                    i += 3;
                    continue;
                }
                "tokio"
                    if i + 4 < len
                        && tokens[i + 2].text == "task"
                        && tokens[i + 3].text == "::"
                        && matches!(tokens[i + 4].text.as_str(), "spawn" | "spawn_blocking" | "spawn_local") =>
                {
                    out.push(tok.line);
                    i += 5;
                    continue;
                }
                "tokio"
                    if i + 4 < len
                        && tokens[i + 2].text == "runtime"
                        && tokens[i + 3].text == "::"
                        && matches!(tokens[i + 4].text.as_str(), "Builder" | "Runtime") =>
                {
                    out.push(tok.line);
                    i += 5;
                    continue;
                }
                "rayon" if matches!(tokens[i + 2].text.as_str(), "spawn" | "scope" | "ThreadPoolBuilder") => {
                    out.push(tok.line);
                    i += 3;
                    continue;
                }
                "crossbeam" if tokens[i + 2].text == "scope" => {
                    out.push(tok.line);
                    i += 3;
                    continue;
                }
                _ => {}
            }
        }
        i += 1;
    }
    out
}

pub(crate) fn find_wall_clock_gates(tokens: &[Token], exempt_periodic_gate_impl: bool) -> Vec<WallClockFinding> {
    let mut findings = Vec::new();
    walk_functions(tokens, false, exempt_periodic_gate_impl, &mut findings);
    findings
}

fn walk_functions(
    slice: &[Token],
    in_periodic_gate: bool,
    exempt_periodic_gate_impl: bool,
    findings: &mut Vec<WallClockFinding>,
) {
    let len = slice.len();
    let mut i = 0usize;
    while i < len {
        if slice[i].kind == TokenKind::Ident && slice[i].text == "impl" {
            let mut k = i + 1;
            let mut has_periodic_gate = false;
            let mut has_for = false;
            while k < len && slice[k].text != "{" && slice[k].text != ";" {
                if slice[k].text == "PeriodicGate" {
                    has_periodic_gate = true;
                } else if slice[k].text == "for" {
                    has_for = true;
                }
                k += 1;
            }
            if k < len && slice[k].text == "{" {
                let end = skip_delim(slice, k, "{", "}");
                let is_pg = has_periodic_gate && !has_for;
                walk_functions(
                    &slice[k + 1..end.saturating_sub(1)],
                    in_periodic_gate || is_pg,
                    exempt_periodic_gate_impl,
                    findings,
                );
                i = end;
                continue;
            }
        }
        if slice[i].kind == TokenKind::Ident
            && slice[i].text == "fn"
            && i + 1 < len
            && slice[i + 1].kind == TokenKind::Ident
        {
            let fn_name = slice[i + 1].text.clone();
            let fn_line = slice[i].line;
            let mut k = i + 2;
            let (mut dp, mut dk) = (0usize, 0usize);
            while k < len {
                if slice[k].kind == TokenKind::Punc {
                    match slice[k].text.as_str() {
                        "(" => dp += 1,
                        ")" => dp = dp.saturating_sub(1),
                        "[" => dk += 1,
                        "]" => dk = dk.saturating_sub(1),
                        ";" if dp == 0 && dk == 0 => {
                            k += 1;
                            break;
                        }
                        "{" if dp == 0 && dk == 0 => {
                            let end = skip_delim(slice, k, "{", "}");
                            if !(exempt_periodic_gate_impl && in_periodic_gate) {
                                let body = &slice[k + 1..end.saturating_sub(1)];
                                if let Some((hit_line, detail)) = first_wall_clock_hit(body) {
                                    findings.push(WallClockFinding {
                                        fn_name,
                                        fn_line,
                                        hit_line,
                                        detail,
                                    });
                                }
                            }
                            k = end;
                            break;
                        }
                        _ => {}
                    }
                }
                k += 1;
            }
            i = k;
            continue;
        }
        i += 1;
    }
}

const DURATION_SUFFIXES: &[&str] = &[
    "_INTERVAL",
    "_TIMEOUT",
    "_DELAY",
    "_COOLDOWN",
    "_DEBOUNCE",
    "_TTL",
    "_WINDOW",
    "_GRACE",
    "_HOLD",
    "_WAIT",
    "_DURATION",
    "_HEARTBEAT",
    "_KEEPALIVE",
    "_QUIET",
    "_CADENCE",
    "_FOR",
    "_AFTER",
    "_REFRESH",
    "_REQUEST_POLL",
    "_SECS",
    "_MILLIS",
    "_MS",
];

const NON_TIME_SUFFIXES: &[&str] = &[
    "_id",
    "_idx",
    "_index",
    "_len",
    "_count",
    "_size",
    "_seq",
    "_gen",
    "_generation",
    "_row",
    "_col",
    "_line",
    "_byte",
    "_bytes",
    "_char",
    "_chars",
    "_page",
    "_width",
    "_height",
    "_pos",
    "_offset",
    "_x",
    "_y",
    "_rect",
    "_scroll",
    "_cursor",
    "_selection",
    "_revision",
    "_epoch",
    "_version",
    "_hash",
    "_key",
    "_slot",
    "_frame",
    "_step",
    "_port",
    "_pid",
    "_fd",
    "_rank",
    "_score",
    "_order",
    "_item",
    "_entry",
    "_node",
    "_panel",
    "_tab",
    "_button",
    "_path",
    "_url",
    "_name",
    "_text",
    "_query",
    "_value",
    "_result",
    "_status",
    "_state",
    "_mode",
    "_kind",
    "_type",
    "_error",
    "_code",
    "_msg",
    "_message",
    "_event",
    "_action",
    "_cmd",
    "_command",
    "_request",
    "_response",
    "_reply",
    "_answer",
    "_output",
    "_input",
    "_max",
    "_min",
    "_total",
    "_num",
    "_limit",
    "_cap",
    "_budget",
    "_frac",
    "_ratio",
    "_scale",
    "_zoom",
    "_alpha",
    "_color",
    "_pixel",
    "_pixels",
    "_px",
    "_pt",
    "_pts",
    "_millis",
];

fn is_duration_ident(s: &str) -> bool {
    if matches!(
        s,
        "Duration"
            | "INTERVAL"
            | "REFRESH"
            | "every"
            | "interval"
            | "timeout"
            | "cooldown"
            | "debounce"
            | "backoff"
            | "ttl"
            | "revalidate_after"
            | "repo_list_ttl"
            | "stall_timeout"
    ) {
        return true;
    }
    if s.starts_with("MAX_") && !(s.ends_with("_WAIT") || s.ends_with("_DURATION")) {
        return false;
    }
    DURATION_SUFFIXES.iter().any(|suffix| s.ends_with(suffix))
}

fn is_now_ident(s: &str) -> bool {
    matches!(s, "now" | "now_instant" | "now_millis")
}

fn is_deadline_or_schedule_ident(s: &str) -> bool {
    matches!(
        s,
        "deadline"
            | "until"
            | "due"
            | "due_at"
            | "retry_at"
            | "next_due"
            | "next_check"
            | "next_poll"
            | "next_refresh"
            | "next_probe"
            | "next_retry"
            | "expires"
            | "expires_at"
            | "last_motion_at"
    )
}

fn is_stored_time_ident(s: &str) -> bool {
    if is_deadline_or_schedule_ident(s)
        || matches!(
            s,
            "enter_at"
                | "loading_at"
                | "next_sync"
                | "next_tick"
                | "next_scan"
                | "next_at"
                | "scheduled"
                | "at"
                | "started_at"
                | "shown_at"
                | "opened_at"
                | "changed_at"
                | "delivered_at"
                | "pressed_at"
                | "fetched_at"
                | "leased_at"
                | "published_at"
                | "budget_end"
        )
        || s.ends_with("_deadline")
        || s.ends_with("_until")
        || s.ends_with("_since")
    {
        return true;
    }
    if s.starts_with("last_") || s.starts_with("next_") {
        return !NON_TIME_SUFFIXES.iter().any(|suffix| s.ends_with(suffix));
    }
    false
}

fn slice_has_instant_now(slice: &[Token]) -> bool {
    slice
        .windows(3)
        .any(|w| matches!(w[0].text.as_str(), "Instant" | "SystemTime") && w[1].text == "::" && w[2].text == "now")
}

fn is_primitive_or_type_ident(tok: &Token) -> bool {
    if tok.kind != TokenKind::Ident {
        return false;
    }
    tok.text.starts_with(|c: char| c.is_ascii_uppercase())
        || matches!(
            tok.text.as_str(),
            "u8" | "u16"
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
                | "bool"
                | "str"
        )
}

fn check_method_wall_clock_hit(body: &[Token], i: usize) -> Option<(usize, &'static str)> {
    if i + 2 >= body.len() || body[i + 1].kind != TokenKind::Ident || body[i + 2].text != "(" {
        return None;
    }
    let line = body[i + 1].line;
    match body[i + 1].text.as_str() {
        "elapsed" => Some((line, "elapsed()")),
        "duration_since" | "saturating_duration_since" | "checked_duration_since" => {
            let end = skip_delim(body, i + 2, "(", ")");
            let is_unix_epoch = body[i + 3..end.saturating_sub(1)]
                .iter()
                .any(|t| t.text == "UNIX_EPOCH");
            (!is_unix_epoch).then_some((line, "duration_since()"))
        }
        "cmp" | "partial_cmp" | "lt" | "le" | "gt" | "ge" => {
            let lo = i.saturating_sub(4);
            let end = skip_delim(body, i + 2, "(", ")");
            let seg = &body[lo..end];
            let has_now_and_time = seg.iter().any(|t| t.kind == TokenKind::Ident && is_now_ident(&t.text))
                && seg.iter().any(|t| {
                    t.kind == TokenKind::Ident && (is_stored_time_ident(&t.text) || is_duration_ident(&t.text))
                });
            (slice_has_instant_now(seg) || has_now_and_time).then_some((line, "time Ord::cmp comparison"))
        }
        _ => None,
    }
}

fn check_comparison_wall_clock_hit(body: &[Token], i: usize) -> Option<(usize, &'static str)> {
    let op = body[i].text.as_str();
    let line = body[i].line;
    if op == "<" && i > 0 {
        let prev = &body[i - 1];
        if matches!(prev.text.as_str(), "::" | "impl" | "for" | "as")
            || (prev.kind == TokenKind::Ident && prev.text.starts_with(|c: char| c.is_ascii_uppercase()))
        {
            return None;
        }
    }
    let mut lstart = i;
    while lstart > 0 && i - lstart < 8 {
        if matches!(
            body[lstart - 1].text.as_str(),
            ";" | "{" | "}" | "," | "&&" | "||" | "=>" | "if" | "while" | "let" | "return" | "="
        ) {
            break;
        }
        lstart -= 1;
    }
    let mut rend = i + 1;
    while rend < body.len() && rend - (i + 1) < 8 {
        if matches!(body[rend].text.as_str(), ";" | "{" | "}" | "," | "&&" | "||" | "=>") {
            break;
        }
        rend += 1;
    }
    let left = &body[lstart..i];
    let right = &body[i + 1..rend];
    if op == ">" {
        if right.is_empty()
            || matches!(
                right[0].text.as_str(),
                "::" | "(" | ")" | "]" | "}" | ";" | "," | "." | "?" | "->"
            )
        {
            return None;
        }
        if left.last().is_some_and(is_primitive_or_type_ident) {
            return None;
        }
    }
    let seg = &body[lstart..rend];
    if slice_has_instant_now(seg) {
        return Some((line, "Instant::now() comparison"));
    }
    if seg
        .iter()
        .any(|t| t.kind == TokenKind::Ident && is_duration_ident(&t.text))
    {
        return Some((line, "Duration/interval threshold comparison"));
    }
    let has_now = seg.iter().any(|t| t.kind == TokenKind::Ident && is_now_ident(&t.text));
    if has_now && seg.iter().any(|t| t.kind == TokenKind::Ident && !is_now_ident(&t.text)) {
        return Some((line, "now vs stored-time comparison"));
    }
    let has_stored = seg
        .iter()
        .any(|t| t.kind == TokenKind::Ident && is_stored_time_ident(&t.text));
    if has_stored
        && seg
            .iter()
            .any(|t| t.kind == TokenKind::Ident && is_deadline_or_schedule_ident(&t.text))
    {
        return Some((line, "deadline/schedule comparison"));
    }
    None
}

fn first_wall_clock_hit(body: &[Token]) -> Option<(usize, &'static str)> {
    for i in 0..body.len() {
        if body[i].kind != TokenKind::Punc {
            continue;
        }
        match body[i].text.as_str() {
            "." | "::" => {
                if let Some(hit) = check_method_wall_clock_hit(body, i) {
                    return Some(hit);
                }
            }
            "-" => {
                let lo = i.saturating_sub(6);
                if slice_has_instant_now(&body[lo..i]) {
                    return Some((body[i].line, "Instant::now() subtraction"));
                }
            }
            ">=" | "<=" | "<" | ">" => {
                if let Some(hit) = check_comparison_wall_clock_hit(body, i) {
                    return Some(hit);
                }
            }
            _ => {}
        }
    }
    None
}
