//! Splits the production code of one parsed file into sites.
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
//! - `impl Worker / <outside fn>` (all other items of that scope)
//!
//! The parser gives the items. Each item is in exactly one site: the body of
//! a function item is the site of that function, a `macro_rules!` body is the
//! site of that macro, the items of an `impl`, a `trait` or an inline `mod`
//! are split again in that scope, and each other item (a `const`, a `static`,
//! a type, a macro invocation) belongs to the `<outside fn>` site of its
//! scope. A function, a closure or an `impl` block inside a function body
//! belongs to that outermost function. A function signature and the header of
//! an `impl`, a `trait` or a `mod` make the names and are in no site. Line
//! numbers are not part of a name. `impl` blocks with the same header share
//! one scope.
//!
//! Two functions can get the same name only when the header chain, the `cfg`
//! attributes and the function name are all equal. `Site::definitions` counts
//! them, and the guard refuses a site with hits and more than one definition.

use std::collections::BTreeMap;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::ToTokens;
use syn::{ImplItem, Item, TraitItem};

use super::parse::{ParsedFile, leading_cfg_attributes};
use super::tokens::{Token, flatten, flatten_into, render};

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

pub(crate) fn split_sites(parsed: &ParsedFile) -> Vec<Site> {
    let mut sites = BTreeMap::new();
    walk_items(&parsed.file.items, &[], false, &mut sites);
    sites.into_values().collect()
}

fn with_cfgs(node: &impl ToTokens, element: &str) -> String {
    let mut out = String::new();
    for cfg in leading_cfg_attributes(node) {
        out.push_str("#[");
        out.push_str(&render(&flatten(cfg)));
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

/// The header of an `impl` or `trait` item: its tokens from the keyword to
/// the body. The body is the last token tree of the item.
fn header(item: &impl ToTokens, keyword: &str) -> String {
    let trees: Vec<TokenTree> = item.to_token_stream().into_iter().collect();
    let start = trees
        .iter()
        .position(|tree| matches!(tree, TokenTree::Ident(ident) if ident == keyword))
        .unwrap_or(0);
    let end = match trees.last() {
        Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace => trees.len() - 1,
        _ => trees.len(),
    };
    let stream: TokenStream = trees[start..end.max(start)].iter().cloned().collect();
    render(&flatten(stream))
}

struct Scope<'a> {
    names: &'a [String],
    in_periodic_gate_impl: bool,
    outside: Vec<Token>,
}

impl Scope<'_> {
    fn add_site(&self, sites: &mut BTreeMap<String, Site>, leaf: &str, tokens: Vec<Token>, is_definition: bool) {
        let name = site_name(self.names, leaf);
        let site = sites.entry(name.clone()).or_insert_with(|| Site {
            name,
            definitions: 0,
            tokens: Vec::new(),
            in_periodic_gate_impl: self.in_periodic_gate_impl,
        });
        if is_definition {
            site.definitions += 1;
        }
        // A separator keeps a comparison window from joining two source ranges.
        if let Some(last) = site.tokens.last() {
            let line = last.line;
            site.tokens.push(Token::separator(line));
        }
        site.tokens.extend(tokens);
    }

    fn add_function(
        &self,
        sites: &mut BTreeMap<String, Site>,
        item: &impl ToTokens,
        name: &syn::Ident,
        block: &syn::Block,
    ) {
        let mut tokens = Vec::new();
        for stmt in &block.stmts {
            flatten_into(stmt.to_token_stream(), &mut tokens);
        }
        self.add_site(sites, &with_cfgs(item, &format!("fn {name}")), tokens, true);
    }

    fn add_outside(&mut self, item: &impl ToTokens) {
        if let Some(last) = self.outside.last() {
            let line = last.line;
            self.outside.push(Token::separator(line));
        }
        flatten_into(item.to_token_stream(), &mut self.outside);
    }

    fn finish(mut self, sites: &mut BTreeMap<String, Site>) {
        let outside = std::mem::take(&mut self.outside);
        if !outside.is_empty() {
            self.add_site(sites, OUTSIDE_FN, outside, false);
        }
    }
}

fn walk_items(items: &[Item], names: &[String], in_periodic_gate_impl: bool, sites: &mut BTreeMap<String, Site>) {
    let mut scope = Scope {
        names,
        in_periodic_gate_impl,
        outside: Vec::new(),
    };
    for item in items {
        match item {
            Item::Fn(function) => scope.add_function(sites, item, &function.sig.ident, &function.block),
            Item::Impl(item_impl) => {
                let header = header(item, "impl");
                let is_gate = header == PERIODIC_GATE_IMPL;
                let mut inner_names = names.to_vec();
                inner_names.push(with_cfgs(item, &header));
                let mut inner = Scope {
                    names: &inner_names,
                    in_periodic_gate_impl: in_periodic_gate_impl || is_gate,
                    outside: Vec::new(),
                };
                for impl_item in &item_impl.items {
                    match impl_item {
                        ImplItem::Fn(method) => inner.add_function(sites, impl_item, &method.sig.ident, &method.block),
                        other => inner.add_outside(other),
                    }
                }
                inner.finish(sites);
            }
            Item::Trait(item_trait) => {
                let mut inner_names = names.to_vec();
                inner_names.push(with_cfgs(item, &header(item, "trait")));
                let mut inner = Scope {
                    names: &inner_names,
                    in_periodic_gate_impl,
                    outside: Vec::new(),
                };
                for trait_item in &item_trait.items {
                    match trait_item {
                        TraitItem::Fn(method) => {
                            if let Some(block) = &method.default {
                                inner.add_function(sites, trait_item, &method.sig.ident, block);
                            }
                        }
                        other => inner.add_outside(other),
                    }
                }
                inner.finish(sites);
            }
            Item::Mod(item_mod) => {
                if let Some((_, inner_items)) = &item_mod.content {
                    let mut inner_names = names.to_vec();
                    inner_names.push(with_cfgs(item, &format!("mod {}", item_mod.ident)));
                    walk_items(inner_items, &inner_names, in_periodic_gate_impl, sites);
                }
            }
            Item::Macro(item_macro) if item_macro.mac.path.is_ident("macro_rules") => {
                let label = item_macro.ident.as_ref().map(ToString::to_string).unwrap_or_default();
                let leaf = with_cfgs(item, &format!("macro_rules! {label}"));
                scope.add_site(sites, &leaf, flatten(item_macro.mac.tokens.clone()), true);
            }
            other => scope.add_outside(other),
        }
    }
    scope.finish(sites);
}
