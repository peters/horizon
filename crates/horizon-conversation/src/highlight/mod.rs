//! Linear-time syntax and diff tokenizers for [`crate::Node::Code`] blocks.
//!
//! Hand-written single-pass lexers keep binary size minimal, incur zero
//! startup or syntax-set decompression cost, guarantee `#![forbid(unsafe_code)]`,
//! and run in strictly bounded O(n) time even on adversarial 256 KiB inputs.

mod clike;
mod structured;

use crate::model::{CodeToken, DocumentLimits, TokenClass};

/// Tokenize `code` according to `language`, returning sorted, non-overlapping
/// [`CodeToken`] byte ranges on valid UTF-8 character boundaries.
///
/// Unknown languages and `None` return an empty vector. Output is capped at
/// [`DocumentLimits::MAX_CODE_TOKENS`] and never panics on any input.
#[must_use]
pub fn tokens(language: Option<&str>, code: &str) -> Vec<CodeToken> {
    if code.is_empty() {
        return Vec::new();
    }
    let Some(lang) = language.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let lower = lang.to_ascii_lowercase();
    let mut sink = TokenSink::new();
    match lower.as_str() {
        "diff" | "patch" => tokenize_diff(code, &mut sink),
        "rust" | "rs" => clike::tokenize(code, clike::Language::Rust, &mut sink),
        "typescript" | "ts" | "tsx" | "javascript" | "js" | "jsx" | "mjs" | "cjs" => {
            clike::tokenize(code, clike::Language::TypeScript, &mut sink);
        }
        "python" | "py" | "py3" => clike::tokenize(code, clike::Language::Python, &mut sink),
        "go" | "golang" => clike::tokenize(code, clike::Language::Go, &mut sink),
        "sh" | "bash" | "zsh" | "shell" | "fish" | "console" => {
            clike::tokenize(code, clike::Language::Shell, &mut sink);
        }
        "c" | "h" | "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => {
            clike::tokenize(code, clike::Language::Cpp, &mut sink);
        }
        "csharp" | "cs" | "c#" => clike::tokenize(code, clike::Language::CSharp, &mut sink),
        "json" | "jsonc" => structured::tokenize_json(code, &mut sink),
        "toml" => structured::tokenize_toml(code, &mut sink),
        "yaml" | "yml" => structured::tokenize_yaml(code, &mut sink),
        "markdown" | "md" => structured::tokenize_markdown(code, &mut sink),
        _ => return Vec::new(),
    }
    sink.into_vec()
}

/// Bounded accumulator enforcing sorted, non-overlapping, char-boundary token
/// invariants for every lexer.
pub(crate) struct TokenSink {
    tokens: Vec<CodeToken>,
    last_end: usize,
}

impl TokenSink {
    fn new() -> Self {
        Self {
            tokens: Vec::new(),
            last_end: 0,
        }
    }

    pub(crate) fn is_full(&self) -> bool {
        self.tokens.len() >= DocumentLimits::MAX_CODE_TOKENS
    }

    pub(crate) fn push(&mut self, start: usize, end: usize, class: TokenClass, code: &str) {
        if self.is_full() || start < self.last_end || start >= end || end > code.len() {
            return;
        }
        if !code.is_char_boundary(start) || !code.is_char_boundary(end) {
            return;
        }
        let (Ok(s), Ok(e)) = (u32::try_from(start), u32::try_from(end)) else {
            return;
        };
        self.last_end = end;
        self.tokens.push(CodeToken { range: s..e, class });
    }

    fn into_vec(self) -> Vec<CodeToken> {
        self.tokens
    }
}

fn tokenize_diff(code: &str, sink: &mut TokenSink) {
    let mut offset = 0;
    for raw_line in code.split_inclusive('\n') {
        if sink.is_full() {
            break;
        }
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let end = offset + line.len();
        if !line.is_empty() {
            let class = if line.starts_with("@@")
                || line.starts_with("+++")
                || line.starts_with("---")
                || line.starts_with("diff ")
                || line.starts_with("index ")
            {
                Some(TokenClass::Hunk)
            } else if line.starts_with('+') {
                Some(TokenClass::Added)
            } else if line.starts_with('-') {
                Some(TokenClass::Removed)
            } else {
                None
            };
            if let Some(token_class) = class {
                sink.push(offset, end, token_class, code);
            }
        }
        offset += raw_line.len();
    }
}

pub(crate) fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

pub(crate) fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

pub(crate) fn scan_number(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    if bytes.get(i) == Some(&b'0')
        && let Some(&next) = bytes.get(i + 1)
        && matches!(next, b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
    {
        i += 2;
        while let Some(&b) = bytes.get(i) {
            if b.is_ascii_hexdigit() || b == b'_' {
                i += 1;
            } else {
                break;
            }
        }
        return i;
    }

    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_digit() || b == b'_' {
            i += 1;
        } else {
            break;
        }
    }
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        while let Some(&b) = bytes.get(i) {
            if b.is_ascii_digit() || b == b'_' {
                i += 1;
            } else {
                break;
            }
        }
    }
    if bytes.get(i).is_some_and(|&b| b == b'e' || b == b'E') {
        let mut exp = i + 1;
        if bytes.get(exp).is_some_and(|&b| b == b'+' || b == b'-') {
            exp += 1;
        }
        if bytes.get(exp).is_some_and(u8::is_ascii_digit) {
            i = exp + 1;
            while let Some(&b) = bytes.get(i) {
                if b.is_ascii_digit() || b == b'_' {
                    i += 1;
                } else {
                    break;
                }
            }
        }
    }
    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_alphanumeric() || b == b'_' {
            i += 1;
        } else {
            break;
        }
    }
    i
}

pub(crate) fn scan_quoted_string(bytes: &[u8], start: usize, quote: u8, allow_newlines: bool) -> usize {
    let mut i = start + 1;
    while let Some(&b) = bytes.get(i) {
        if b == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == quote {
            return i + 1;
        }
        if b == b'\n' && !allow_newlines {
            return i;
        }
        i += 1;
    }
    bytes.len()
}
