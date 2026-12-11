//! G1 and G2 raw-spawn hit detection on the tokens of one site.
//!
//! A hit is one use of a thread or runtime constructor, not its import:
//!
//! - a path such as `thread::spawn`, `thread::Builder`, `thread::scope`,
//!   `tokio::spawn`, `tokio::task::spawn_blocking`, `tokio::runtime::Builder`,
//!   `rayon::spawn` or `crossbeam::scope`, also through an imported module
//!   alias (`use std::thread as th; th::spawn(..)`);
//! - a bare use of an imported constructor (`use std::thread::spawn;
//!   spawn(..)`), counted at each use;
//! - a method call `.spawn(..)`, `.spawn_blocking(..)`, `.spawn_local(..)` or
//!   `.spawn_scoped(..)` (and the other names in `SPAWN_METHODS`) that has an
//!   argument, unless the first argument is a `WorkSource::` path. A call
//!   without an argument starts a child process, and a `WorkSource::` first
//!   argument is the `BackgroundWork` registry.
//!
//! One source expression can give more than one hit
//! (`thread::Builder::new().spawn(f)` gives two). The tables store the hit
//! count of a site.

use std::collections::{BTreeMap, BTreeSet};

use super::scanner::{Token, TokenKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Module {
    Thread,
    Tokio,
    TokioTask,
    TokioRuntime,
    Pool,
}

impl Module {
    fn constructors(self) -> &'static [&'static str] {
        match self {
            Self::Thread => &["spawn", "scope", "Builder"],
            Self::Tokio => &["spawn"],
            Self::TokioTask => &[
                "spawn",
                "spawn_blocking",
                "spawn_local",
                "JoinSet",
                "LocalSet",
                "Builder",
            ],
            Self::TokioRuntime => &["Builder", "Runtime", "Handle"],
            Self::Pool => &[
                "spawn",
                "spawn_fifo",
                "scope",
                "scope_fifo",
                "join",
                "ThreadPoolBuilder",
                "ThreadPool",
            ],
        }
    }
}

const SPAWN_METHODS: &[&str] = &[
    "spawn",
    "spawn_blocking",
    "spawn_local",
    "spawn_scoped",
    "spawn_unchecked",
    "spawn_fifo",
    "spawn_on",
    "spawn_local_on",
    "spawn_blocking_on",
    "spawn_pinned",
    "spawn_broadcast",
];

/// The file-wide view of the `use` statements that the hit scan needs.
#[derive(Debug, Default)]
pub(crate) struct SpawnImports {
    modules: BTreeMap<String, Module>,
    constructors: BTreeSet<String>,
    /// Imports that the guard refuses, because they make later uses
    /// invisible to a token scan: `(line, message)`.
    pub(crate) refused: Vec<(usize, String)>,
}

struct UseLeaf {
    path: Vec<String>,
    /// `None` for a glob import.
    local: Option<String>,
    line: usize,
}

fn module_of_path(path: &[String]) -> Option<Module> {
    let segments: Vec<&str> = path.iter().map(String::as_str).collect();
    match segments.as_slice() {
        [.., "tokio", "task"] => Some(Module::TokioTask),
        [.., "tokio", "runtime"] => Some(Module::TokioRuntime),
        [.., "thread"] => Some(Module::Thread),
        ["tokio"] | ["", "tokio"] => Some(Module::Tokio),
        ["rayon" | "crossbeam" | "crossbeam_utils", ..] | ["", "rayon" | "crossbeam" | "crossbeam_utils", ..] => {
            Some(Module::Pool)
        }
        _ => None,
    }
}

fn is_use_statement(tokens: &[Token], i: usize) -> bool {
    tokens[i].kind == TokenKind::Ident && tokens[i].text == "use" && tokens.get(i + 1).is_none_or(|t| t.text != "<")
}

fn use_statement_end(tokens: &[Token], i: usize) -> usize {
    tokens
        .iter()
        .enumerate()
        .skip(i)
        .find(|(_, tok)| tok.text == ";")
        .map_or(tokens.len(), |(k, _)| k + 1)
}

/// Parses one use tree that starts at `i` and returns the index after it.
fn parse_use_tree(
    tokens: &[Token],
    mut i: usize,
    end: usize,
    mut prefix: Vec<String>,
    out: &mut Vec<UseLeaf>,
) -> usize {
    while i < end {
        let tok = &tokens[i];
        match tok.text.as_str() {
            "::" => {
                if prefix.is_empty() {
                    prefix.push(String::new());
                }
                i += 1;
            }
            "{" => {
                i += 1;
                while i < end && tokens[i].text != "}" {
                    let next = parse_use_tree(tokens, i, end, prefix.clone(), out);
                    i = if next == i { i + 1 } else { next };
                    if i < end && tokens[i].text == "," {
                        i += 1;
                    }
                }
                return (i + 1).min(end);
            }
            "*" => {
                out.push(UseLeaf {
                    path: prefix,
                    local: None,
                    line: tok.line,
                });
                return i + 1;
            }
            _ if tok.kind == TokenKind::Ident => {
                let segment = tok.text.clone();
                let line = tok.line;
                i += 1;
                if i < end && tokens[i].text == "::" {
                    prefix.push(segment);
                    i += 1;
                    continue;
                }
                let mut path = prefix;
                let mut local = segment.clone();
                if segment == "self" {
                    local = path.last().cloned().unwrap_or_default();
                } else {
                    path.push(segment);
                }
                if i + 1 < end && tokens[i].text == "as" {
                    local.clone_from(&tokens[i + 1].text);
                    i += 2;
                }
                out.push(UseLeaf {
                    path,
                    local: Some(local),
                    line,
                });
                return i;
            }
            _ => return i,
        }
    }
    i
}

pub(crate) fn collect_imports(tokens: &[Token]) -> SpawnImports {
    let mut imports = SpawnImports::default();
    let mut i = 0usize;
    while i < tokens.len() {
        if !is_use_statement(tokens, i) {
            i += 1;
            continue;
        }
        let end = use_statement_end(tokens, i);
        let reexport = i > 0 && matches!(tokens[i - 1].text.as_str(), "pub" | ")");
        let mut leaves = Vec::new();
        parse_use_tree(tokens, i + 1, end.saturating_sub(1), Vec::new(), &mut leaves);
        for leaf in leaves {
            let module = module_of_path(&leaf.path);
            let Some(local) = leaf.local else {
                if module.is_some() {
                    imports.refused.push((
                        leaf.line,
                        format!(
                            "glob import of `{}` hides thread starts from the scan; import the names",
                            leaf.path.join("::")
                        ),
                    ));
                }
                continue;
            };
            let parent = leaf.path.split_last().and_then(|(last, parent)| {
                module_of_path(parent).filter(|module| module.constructors().contains(&last.as_str()))
            });
            if reexport && (module.is_some() || parent.is_some()) {
                imports.refused.push((
                    leaf.line,
                    format!(
                        "re-export of `{}` hides thread starts in other files from the scan",
                        leaf.path.join("::")
                    ),
                ));
            }
            if let Some(module) = module {
                imports.modules.insert(local, module);
            } else if parent.is_some() {
                imports.constructors.insert(local);
            }
        }
        i = end;
    }
    imports
}

fn module_at(tokens: &[Token], i: usize, imports: &SpawnImports) -> Option<Module> {
    let after_path = i > 0 && tokens[i - 1].text == "::";
    let after_tokio = after_path && i >= 2 && tokens[i - 2].text == "tokio";
    match tokens[i].text.as_str() {
        "task" if after_tokio => Some(Module::TokioTask),
        "runtime" if after_tokio => Some(Module::TokioRuntime),
        "thread" => Some(Module::Thread),
        "tokio" => Some(Module::Tokio),
        "rayon" | "crossbeam" | "crossbeam_utils" => Some(Module::Pool),
        name if !after_path => imports.modules.get(name).copied(),
        _ => None,
    }
}

fn is_raw_spawn_method_call(tokens: &[Token], i: usize) -> bool {
    if !SPAWN_METHODS.contains(&tokens[i].text.as_str()) {
        return false;
    }
    match tokens.get(i + 1).map(|t| t.text.as_str()) {
        // A turbofish names the closure types: only a thread start has them.
        Some("::") => true,
        Some("(") => {
            let first = tokens.get(i + 2).map(|t| t.text.as_str());
            let second = tokens.get(i + 3).map(|t| t.text.as_str());
            let no_argument = first == Some(")");
            let registry = first == Some("WorkSource") && second == Some("::");
            !no_argument && !registry
        }
        _ => false,
    }
}

/// Returns the line of each raw-spawn hit in the tokens of one site.
pub(crate) fn raw_spawn_hits(tokens: &[Token], imports: &SpawnImports) -> Vec<usize> {
    let mut hits = Vec::new();
    let len = tokens.len();
    let mut i = 0usize;
    while i < len {
        if is_use_statement(tokens, i) {
            i = use_statement_end(tokens, i);
            continue;
        }
        let tok = &tokens[i];
        if tok.kind != TokenKind::Ident {
            i += 1;
            continue;
        }
        let prev = if i > 0 { tokens[i - 1].text.as_str() } else { "" };
        if prev == "." {
            if is_raw_spawn_method_call(tokens, i) {
                hits.push(tok.line);
            }
        } else if let Some(module) = module_at(tokens, i, imports)
            && i + 2 < len
            && tokens[i + 1].text == "::"
            && module.constructors().contains(&tokens[i + 2].text.as_str())
        {
            hits.push(tok.line);
        } else if !matches!(prev, "::" | "fn") && imports.constructors.contains(&tok.text) {
            hits.push(tok.line);
        }
        i += 1;
    }
    hits
}
