//! Splits the production tokens of one file into sites.
//!
//! A site is the unit that a table row names. Its name is the chain of the
//! enclosing `mod`, `trait` and `impl` headers, then the outermost function:
//!
//! - `fn start` (a free function)
//! - `impl LocalCloneDriver / fn poll`
//! - `impl Drop for Worker / fn drop`
//! - `impl<T: Send> Queue<T> / fn new`
//! - `#[cfg(target_os = linux)] fn start` (a `cfg` attribute is part of the name)
//! - `macro_rules! retry` (the complete macro body)
//! - `impl Worker / <outside fn>` (all tokens of that scope outside a function)
//!
//! Each production token that can hold an expression belongs to exactly one
//! site: a token of a function body or of a macro body belongs to that
//! function or macro, and each other token belongs to the `<outside fn>` site
//! of its scope. Only the headers that make the names (a function signature
//! and an `impl`, `trait` or `mod` header) and attributes are in no site. A
//! function, a closure or an `impl` block inside a function body belongs to
//! that outermost function. Line numbers are not part of a name. `impl` blocks
//! with the same header share one scope.
//!
//! Two functions can get the same name only when the header chain, the `cfg`
//! attributes and the function name are all equal. `Site::definitions` counts
//! them, and the guard refuses a site with hits and more than one definition.

use std::collections::BTreeMap;

use super::scanner::{Token, TokenKind, skip_delim};

pub(crate) const OUTSIDE_FN: &str = "<outside fn>";
const PERIODIC_GATE_IMPL: &str = "impl PeriodicGate";

#[derive(Clone, Debug)]
pub(crate) struct Site {
    pub(crate) name: String,
    /// Number of functions (or macros) in the file that have this name.
    pub(crate) definitions: usize,
    pub(crate) tokens: Vec<Token>,
    pub(crate) in_periodic_gate_impl: bool,
}

pub(crate) fn split_sites(tokens: &[Token]) -> Vec<Site> {
    let mut sites = BTreeMap::new();
    walk_scope(tokens, &[], false, &mut sites);
    sites.into_values().collect()
}

fn is_word(tok: &Token) -> bool {
    matches!(
        tok.kind,
        TokenKind::Ident | TokenKind::Num | TokenKind::Lifetime | TokenKind::Str | TokenKind::Char
    )
}

/// Renders header tokens as one canonical line. String quotes are dropped so
/// that a name needs no escapes in a table.
fn render(tokens: &[Token]) -> String {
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

fn with_cfgs(cfgs: &[String], element: &str) -> String {
    let mut out = String::new();
    for cfg in cfgs {
        out.push_str("#[");
        out.push_str(cfg);
        out.push_str("] ");
    }
    out.push_str(element);
    out
}

fn site_name(scope: &[String], leaf: &str) -> String {
    let mut out = scope.join(" / ");
    if !out.is_empty() {
        out.push_str(" / ");
    }
    out.push_str(leaf);
    out
}

fn separator(line: usize) -> Token {
    Token {
        kind: TokenKind::Punc,
        text: String::from(";"),
        line,
    }
}

fn add_tokens(
    sites: &mut BTreeMap<String, Site>,
    name: String,
    tokens: &[Token],
    is_definition: bool,
    in_periodic_gate_impl: bool,
) {
    let site = sites.entry(name.clone()).or_insert_with(|| Site {
        name,
        definitions: 0,
        tokens: Vec::new(),
        in_periodic_gate_impl,
    });
    if is_definition {
        site.definitions += 1;
    }
    // A separator keeps a comparison window from joining two source ranges.
    if let Some(last) = site.tokens.last() {
        let line = last.line;
        site.tokens.push(separator(line));
    }
    site.tokens.extend_from_slice(tokens);
}

/// Skips `pub`, `pub(...)`, `async`, `unsafe`, `default`, `const` and
/// `extern "abi"` in front of an item keyword.
fn skip_modifiers(tokens: &[Token], mut i: usize) -> usize {
    let len = tokens.len();
    while i < len && tokens[i].kind == TokenKind::Ident {
        match tokens[i].text.as_str() {
            "pub" => {
                i += 1;
                if i < len && tokens[i].text == "(" {
                    i = skip_delim(tokens, i, "(", ")");
                }
            }
            "async" | "unsafe" | "default" | "const" => i += 1,
            "extern" => {
                i += 1;
                if i < len && tokens[i].kind == TokenKind::Str {
                    i += 1;
                }
            }
            _ => break,
        }
    }
    i
}

/// Index of the body `{` of the item whose header starts at `from`, or `None`
/// when the item ends with `;` first.
fn find_body_open(tokens: &[Token], from: usize) -> Option<usize> {
    let (mut parens, mut brackets) = (0usize, 0usize);
    for (k, tok) in tokens.iter().enumerate().skip(from) {
        if tok.kind != TokenKind::Punc {
            continue;
        }
        match tok.text.as_str() {
            "(" => parens += 1,
            ")" => parens = parens.saturating_sub(1),
            "[" => brackets += 1,
            "]" => brackets = brackets.saturating_sub(1),
            "{" if parens == 0 && brackets == 0 => return Some(k),
            ";" if parens == 0 && brackets == 0 => return None,
            _ => {}
        }
    }
    None
}

fn item_end_without_body(tokens: &[Token], from: usize) -> usize {
    tokens
        .iter()
        .enumerate()
        .skip(from)
        .find(|(_, tok)| tok.text == ";")
        .map_or(tokens.len(), |(k, _)| k + 1)
}

enum Item {
    Function,
    Scope,
    Module,
    Macro,
}

fn item_at(tokens: &[Token], k: usize, at_item_start: bool) -> Option<Item> {
    let tok = tokens.get(k)?;
    if tok.kind != TokenKind::Ident {
        return None;
    }
    let next = tokens.get(k + 1);
    let next_is_ident = next.is_some_and(|t| t.kind == TokenKind::Ident);
    match tok.text.as_str() {
        "fn" if next_is_ident => Some(Item::Function),
        "impl" if at_item_start => Some(Item::Scope),
        "trait" if at_item_start && next_is_ident => Some(Item::Scope),
        "mod" if at_item_start && next_is_ident => Some(Item::Module),
        "macro_rules" if next.is_some_and(|t| t.text == "!") => Some(Item::Macro),
        _ => None,
    }
}

fn walk_scope(tokens: &[Token], scope: &[String], in_periodic_gate_impl: bool, sites: &mut BTreeMap<String, Site>) {
    let len = tokens.len();
    let outside_name = site_name(scope, OUTSIDE_FN);
    let mut outside: Vec<Token> = Vec::new();
    let mut cfgs: Vec<String> = Vec::new();
    let mut at_item_start = true;
    let mut i = 0usize;

    while i < len {
        if tokens[i].text == "#" && tokens[i].kind == TokenKind::Punc {
            let inner_attr = tokens.get(i + 1).is_some_and(|t| t.text == "!");
            let open = i + 1 + usize::from(inner_attr);
            if tokens.get(open).is_some_and(|t| t.text == "[") {
                let end = skip_delim(tokens, open, "[", "]");
                let inner = &tokens[open + 1..end.saturating_sub(1)];
                if !inner_attr && inner.first().is_some_and(|t| t.text == "cfg") {
                    cfgs.push(render(inner));
                }
                at_item_start = true;
                i = end;
                continue;
            }
        }

        let k = skip_modifiers(tokens, i);
        let Some(item) = item_at(tokens, k, at_item_start || k > i) else {
            at_item_start = matches!(tokens[i].text.as_str(), ";" | "}");
            outside.push(tokens[i].clone());
            cfgs.clear();
            i += 1;
            continue;
        };
        if let Some(last) = outside.last() {
            let line = last.line;
            outside.push(separator(line));
        }
        i = match item {
            Item::Function => {
                let name = site_name(scope, &with_cfgs(&cfgs, &format!("fn {}", tokens[k + 1].text)));
                match find_body_open(tokens, k + 2) {
                    Some(open) => {
                        let end = skip_delim(tokens, open, "{", "}");
                        add_tokens(
                            sites,
                            name,
                            &tokens[open + 1..end.saturating_sub(1)],
                            true,
                            in_periodic_gate_impl,
                        );
                        end
                    }
                    None => item_end_without_body(tokens, k + 2),
                }
            }
            Item::Scope | Item::Module => match find_body_open(tokens, k + 1) {
                Some(open) => {
                    let end = skip_delim(tokens, open, "{", "}");
                    let header = render(&tokens[k..open]);
                    let is_gate = header == PERIODIC_GATE_IMPL;
                    let mut inner_scope = scope.to_vec();
                    inner_scope.push(with_cfgs(&cfgs, &header));
                    walk_scope(
                        &tokens[open + 1..end.saturating_sub(1)],
                        &inner_scope,
                        in_periodic_gate_impl || is_gate,
                        sites,
                    );
                    end
                }
                None => item_end_without_body(tokens, k + 1),
            },
            Item::Macro => {
                let name_tok = tokens.get(k + 2);
                let label = name_tok.map_or("", |t| t.text.as_str());
                let name = site_name(scope, &with_cfgs(&cfgs, &format!("macro_rules! {label}")));
                let open = k + 3;
                let end = match tokens.get(open).map(|t| t.text.as_str()) {
                    Some("{") => skip_delim(tokens, open, "{", "}"),
                    Some("(") => skip_delim(tokens, open, "(", ")"),
                    Some("[") => skip_delim(tokens, open, "[", "]"),
                    _ => (open + 1).min(len),
                };
                add_tokens(sites, name, &tokens[open.min(len)..end], true, in_periodic_gate_impl);
                end
            }
        };
        cfgs.clear();
        at_item_start = true;
    }

    if !outside.is_empty() {
        add_tokens(sites, outside_name, &outside, false, in_periodic_gate_impl);
    }
}
