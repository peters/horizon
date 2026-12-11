//! G1 and G2 raw-spawn hit detection on the tokens of one site.
//!
//! A hit is one use of a thread or runtime constructor, not its import:
//!
//! - a path such as `thread::spawn`, `thread::Builder`, `thread::scope`,
//!   `tokio::spawn`, `tokio::task::spawn_blocking`, `tokio::runtime::Builder`,
//!   `rayon::spawn` or `crossbeam::scope`, also through an imported module
//!   alias (`use std::thread as th; th::spawn(..)`);
//! - a bare use of an imported constructor (`use std::thread::spawn;
//!   spawn(..)`), counted at each use. The parser gives the `use` items, and
//!   they are not in the tokens of a site;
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

use syn::{ItemUse, UseTree, Visibility};

use super::tokens::{Token, TokenKind};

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
    /// invisible to the scan: `(line, message)`.
    pub(crate) refused: Vec<(usize, String)>,
}

struct UseLeaf {
    path: Vec<String>,
    /// `None` for a glob import.
    local: Option<String>,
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

fn use_leaves(tree: &UseTree, mut prefix: Vec<String>, out: &mut Vec<UseLeaf>) {
    let mut named = |name: &syn::Ident, rename: Option<&syn::Ident>, mut path: Vec<String>| {
        let mut local = name.to_string();
        if name == "self" {
            local = path.last().cloned().unwrap_or_default();
        } else {
            path.push(name.to_string());
        }
        if let Some(rename) = rename {
            local = rename.to_string();
        }
        out.push(UseLeaf {
            path,
            local: Some(local),
        });
    };
    match tree {
        UseTree::Path(path) => {
            prefix.push(path.ident.to_string());
            use_leaves(&path.tree, prefix, out);
        }
        UseTree::Name(name) => named(&name.ident, None, prefix),
        UseTree::Rename(rename) => named(&rename.ident, Some(&rename.rename), prefix),
        UseTree::Glob(_) => out.push(UseLeaf {
            path: prefix,
            local: None,
        }),
        UseTree::Group(group) => {
            for item in &group.items {
                use_leaves(item, prefix.clone(), out);
            }
        }
    }
}

/// Reads the parsed `use` items of the production code of one file.
pub(crate) fn collect_imports(uses: &[ItemUse]) -> SpawnImports {
    let mut imports = SpawnImports::default();
    for item_use in uses {
        let line = item_use.use_token.span.start().line;
        let reexport = !matches!(item_use.vis, Visibility::Inherited);
        let prefix = if item_use.leading_colon.is_some() {
            vec![String::new()]
        } else {
            Vec::new()
        };
        let mut leaves = Vec::new();
        use_leaves(&item_use.tree, prefix, &mut leaves);
        for leaf in leaves {
            let module = module_of_path(&leaf.path);
            let Some(local) = leaf.local else {
                if module.is_some() {
                    imports.refused.push((
                        line,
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
                    line,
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
