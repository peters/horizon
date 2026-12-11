//! Flat tokens for the hit scans.
//!
//! `proc_macro2` (the lexer that `syn` uses) decides what a string, a comment,
//! a character, a lifetime and a delimiter group is. This module only flattens
//! its token trees into a list, so that the hit scans can look at a window of
//! tokens. Each group is balanced by construction.

use proc_macro2::{Delimiter, TokenStream, TokenTree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TokenKind {
    Ident,
    Num,
    Str,
    Char,
    Lifetime,
    Punc,
}

/// Source position of a token: `(line, column)`, as `proc_macro2` reports it.
pub(crate) type Position = (usize, usize);

#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub(crate) kind: TokenKind,
    pub(crate) text: String,
    pub(crate) line: usize,
    pub(crate) column: usize,
}

impl Token {
    pub(crate) fn position(&self) -> Position {
        (self.line, self.column)
    }

    pub(crate) fn separator(line: usize) -> Self {
        Self {
            kind: TokenKind::Punc,
            text: String::from(";"),
            line,
            column: usize::MAX,
        }
    }
}

/// Operators of two characters that the hit scans read as one token.
const PAIRS: &[&str] = &[
    "::", ">=", "<=", "==", "!=", "=>", "->", "&&", "||", "..", "+=", "-=", "*=", "/=", "<<", ">>",
];

fn push(out: &mut Vec<Token>, kind: TokenKind, text: String, span: proc_macro2::Span) {
    let start = span.start();
    out.push(Token {
        kind,
        text,
        line: start.line,
        column: start.column,
    });
}

/// `true` when `trees[i..]` starts with a doc comment, which the lexer gives
/// as `#[doc = ".."]` or `#![doc = ".."]`. Returns the number of trees in it.
fn doc_attribute_len(trees: &[TokenTree], i: usize) -> Option<usize> {
    let TokenTree::Punct(pound) = trees.get(i)? else {
        return None;
    };
    if pound.as_char() != '#' {
        return None;
    }
    let inner = matches!(trees.get(i + 1), Some(TokenTree::Punct(bang)) if bang.as_char() == '!');
    let group_at = i + 1 + usize::from(inner);
    let TokenTree::Group(group) = trees.get(group_at)? else {
        return None;
    };
    if group.delimiter() != Delimiter::Bracket {
        return None;
    }
    let mut content = group.stream().into_iter();
    let is_doc = matches!(content.next(), Some(TokenTree::Ident(name)) if name == "doc")
        && matches!(content.next(), Some(TokenTree::Punct(eq)) if eq.as_char() == '=');
    is_doc.then_some(group_at + 1 - i)
}

fn push_literal(out: &mut Vec<Token>, text: String, span: proc_macro2::Span) {
    let first = text.chars().next().unwrap_or('"');
    if first.is_ascii_digit() {
        // A number is split at each character that is not a letter, a digit
        // or `_`, so `1.5` is three tokens in a window, the same as `a.b`.
        let mut run = String::new();
        for ch in text.chars() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                run.push(ch);
            } else {
                if !run.is_empty() {
                    push(out, TokenKind::Num, std::mem::take(&mut run), span);
                }
                push(out, TokenKind::Punc, ch.to_string(), span);
            }
        }
        if !run.is_empty() {
            push(out, TokenKind::Num, run, span);
        }
    } else if first == '\'' || text.starts_with("b'") {
        push(out, TokenKind::Char, text, span);
    } else {
        push(out, TokenKind::Str, text, span);
    }
}

pub(crate) fn flatten_into(stream: TokenStream, out: &mut Vec<Token>) {
    let trees: Vec<TokenTree> = stream.into_iter().collect();
    let mut i = 0usize;
    while i < trees.len() {
        if let Some(len) = doc_attribute_len(&trees, i) {
            i += len;
            continue;
        }
        match &trees[i] {
            TokenTree::Group(group) => {
                let (open, close) = match group.delimiter() {
                    Delimiter::Parenthesis => ("(", ")"),
                    Delimiter::Brace => ("{", "}"),
                    Delimiter::Bracket => ("[", "]"),
                    Delimiter::None => ("", ""),
                };
                if !open.is_empty() {
                    push(out, TokenKind::Punc, open.to_owned(), group.span_open());
                }
                flatten_into(group.stream(), out);
                if !close.is_empty() {
                    push(out, TokenKind::Punc, close.to_owned(), group.span_close());
                }
            }
            TokenTree::Ident(ident) => push(out, TokenKind::Ident, ident.to_string(), ident.span()),
            TokenTree::Literal(literal) => push_literal(out, literal.to_string(), literal.span()),
            TokenTree::Punct(punct) => {
                let ch = punct.as_char();
                if ch == '\''
                    && let Some(TokenTree::Ident(name)) = trees.get(i + 1)
                {
                    push(out, TokenKind::Lifetime, format!("'{name}"), punct.span());
                    i += 2;
                    continue;
                }
                // Two operator characters that touch in the source are one
                // token. The positions decide this, because the parser prints
                // some pairs (the `||` of a closure) as two separate tokens.
                if let Some(TokenTree::Punct(next)) = trees.get(i + 1) {
                    let (here, there) = (punct.span().start(), next.span().start());
                    let touches = here.line == there.line && here.column + 1 == there.column;
                    let pair: String = [ch, next.as_char()].iter().collect();
                    if touches && PAIRS.contains(&pair.as_str()) {
                        push(out, TokenKind::Punc, pair, punct.span());
                        i += 2;
                        continue;
                    }
                }
                push(out, TokenKind::Punc, ch.to_string(), punct.span());
            }
        }
        i += 1;
    }
}

pub(crate) fn flatten(stream: TokenStream) -> Vec<Token> {
    let mut out = Vec::new();
    flatten_into(stream, &mut out);
    out
}

/// Index after the group that opens at `idx`. The groups come from the lexer,
/// so they balance.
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

fn is_word(tok: &Token) -> bool {
    matches!(
        tok.kind,
        TokenKind::Ident | TokenKind::Num | TokenKind::Lifetime | TokenKind::Str | TokenKind::Char
    )
}

/// Renders header tokens as one canonical line. String quotes are dropped so
/// that a site name needs no escapes in a table.
pub(crate) fn render(tokens: &[Token]) -> String {
    let mut out = String::new();
    let mut prev: Option<&Token> = None;
    for tok in tokens {
        if let Some(prev) = prev {
            let spaced_op = |t: &Token| matches!(t.text.as_str(), "=" | "+" | "->");
            if (is_word(prev) && is_word(tok))
                || matches!(prev.text.as_str(), "," | ":")
                || (prev.text == ">" && is_word(tok))
                || spaced_op(prev)
                || spaced_op(tok)
            {
                out.push(' ');
            }
        }
        if tok.kind == TokenKind::Str {
            out.push_str(&tok.text.replace('"', ""));
        } else {
            out.push_str(&tok.text);
        }
        prev = Some(tok);
    }
    out
}

pub(crate) fn names_background_work(tokens: &[Token]) -> bool {
    tokens.iter().any(|tok| {
        tok.kind == TokenKind::Ident
            && matches!(
                tok.text.as_str(),
                "BackgroundWork" | "WorkSource" | "WorkTicket" | "PeriodicGate"
            )
    })
}
