//! Parses one source file with `syn` and removes the test-only nodes.
//!
//! The parser decides all structure: where an item, a statement, a field or a
//! match arm ends, what a generic argument is, and what a comparison is. This
//! module makes three decisions on top of it, each on a parsed node.
//!
//! **Which attribute is test-only.** `#[cfg(P)]` is test-only when `P` cannot
//! be true without `test`: `test`, `all(..)` with one such part, or `any(..)`
//! where each part is such. `not(..)`, `cfg_attr(test, ..)`,
//! `any(test, feature = "x")` and each other predicate are not test-only, so
//! the node stays and the scan reads it as production code.
//!
//! **Which nodes can be removed.** A node with a test-only attribute is
//! removed only in a position where the compiler accepts `cfg`: an item, an
//! `impl`, `trait` or `extern` item, a statement, a struct or tuple field, an
//! enum variant, a match arm, a field of a struct literal and a field of a
//! struct pattern. A test-only attribute in any other position (an inner
//! `#![cfg(test)]`, a call argument, a function parameter, a generic parameter, the tokens
//! of a macro invocation) removes nothing, so that code is scanned as production
//! code. That direction gives a false finding, never a missed hit.
//!
//! **Which `<` and `>` are comparisons.** Only the operator of a parsed
//! binary expression. The tokens of a macro invocation are not parsed, so for
//! those tokens `wall_clock.rs` uses a token rule.

use std::collections::BTreeSet;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::ToTokens;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::visit_mut::{self, VisitMut};
use syn::{BinOp, Expr, Item, ItemUse, Lit, Meta, Stmt};

use super::tokens::{Position, flatten};

/// The syntax position of a removed test-only node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NodeKind {
    Item,
    ImplItem,
    TraitItem,
    ForeignItem,
    Statement,
    Field,
    TupleField,
    Variant,
    Arm,
    FieldValue,
    FieldPattern,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Removed {
    pub(crate) kind: NodeKind,
    /// Position of the first token of the node (its first attribute).
    pub(crate) start: Position,
    /// Position after the last token of the node.
    pub(crate) end: Position,
}

/// A `mod name;` declaration that is not test-only.
#[derive(Clone, Debug)]
pub(crate) struct ModuleDeclaration {
    /// Names of the inline modules around the declaration.
    pub(crate) inline_parents: Vec<String>,
    pub(crate) name: String,
    /// The value of a `#[path = ".."]` attribute.
    pub(crate) path_attribute: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Angles {
    /// Operators of parsed `<`, `<=`, `>` and `>=` expressions.
    pub(crate) comparisons: BTreeSet<Position>,
    /// `<`, `<=`, `>` and `>=` tokens in token streams that are not parsed
    /// (the tokens of a macro invocation).
    pub(crate) unparsed: BTreeSet<Position>,
}

pub(crate) struct ParsedFile {
    /// The file without test-only nodes and without `use` items.
    pub(crate) file: syn::File,
    /// The `use` items of the production code, at any depth.
    pub(crate) uses: Vec<ItemUse>,
    pub(crate) removed: Vec<Removed>,
    /// Positions of test-only attributes that removed nothing.
    pub(crate) kept_test_attributes: Vec<Position>,
    pub(crate) angles: Angles,
    pub(crate) modules: Vec<ModuleDeclaration>,
    /// Lines of syntax that the parser kept as plain tokens.
    pub(crate) verbatim_lines: Vec<usize>,
}

/// Splits the content of `all(..)` or `any(..)` at its commas.
fn predicate_parts(stream: TokenStream) -> Vec<Vec<TokenTree>> {
    let mut parts = vec![Vec::new()];
    for tree in stream {
        if matches!(&tree, TokenTree::Punct(punct) if punct.as_char() == ',') {
            parts.push(Vec::new());
        } else if let Some(last) = parts.last_mut() {
            last.push(tree);
        }
    }
    parts.retain(|part| !part.is_empty());
    parts
}

/// `true` when the `cfg` predicate cannot be true without `test`.
fn predicate_needs_test(predicate: &[TokenTree]) -> bool {
    match predicate {
        [TokenTree::Ident(name)] => name == "test",
        [TokenTree::Ident(name), TokenTree::Group(group)] if group.delimiter() == Delimiter::Parenthesis => {
            let parts = predicate_parts(group.stream());
            if name == "all" {
                parts.iter().any(|part| predicate_needs_test(part))
            } else if name == "any" {
                !parts.is_empty() && parts.iter().all(|part| predicate_needs_test(part))
            } else {
                false
            }
        }
        _ => false,
    }
}

/// The content of each outer attribute at the start of `tokens`.
fn leading_attributes(tokens: TokenStream) -> Vec<TokenStream> {
    let mut attributes = Vec::new();
    let mut trees = tokens.into_iter();
    while let Some(TokenTree::Punct(pound)) = trees.next() {
        if pound.as_char() != '#' {
            break;
        }
        match trees.next() {
            Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Bracket => {
                attributes.push(group.stream());
            }
            _ => break,
        }
    }
    attributes
}

/// The predicate of `cfg(..)`, when the attribute content is a `cfg`.
fn cfg_predicate(attribute: TokenStream) -> Option<Vec<TokenTree>> {
    let mut trees = attribute.into_iter();
    match (trees.next(), trees.next(), trees.next()) {
        (Some(TokenTree::Ident(name)), Some(TokenTree::Group(group)), None)
            if name == "cfg" && group.delimiter() == Delimiter::Parenthesis =>
        {
            Some(group.stream().into_iter().collect())
        }
        _ => None,
    }
}

fn is_test_only_attribute(attribute: TokenStream) -> bool {
    cfg_predicate(attribute).is_some_and(|predicate| predicate_needs_test(&predicate))
}

/// The contents of the leading `cfg` attributes of a node, for its site name.
pub(crate) fn leading_cfg_attributes(node: &impl ToTokens) -> Vec<TokenStream> {
    leading_attributes(node.to_token_stream())
        .into_iter()
        .filter(|attribute| cfg_predicate(attribute.clone()).is_some())
        .collect()
}

fn node_range(tokens: TokenStream) -> (Position, Position) {
    let mut trees = tokens.into_iter();
    let Some(first) = trees.next() else {
        return ((0, 0), (0, 0));
    };
    let start = first.span().start();
    let end = trees.last().unwrap_or(first).span().end();
    ((start.line, start.column), (end.line, end.column))
}

#[derive(Default)]
struct Strip {
    uses: Vec<ItemUse>,
    removed: Vec<Removed>,
}

impl Strip {
    fn keeps(&mut self, node: &impl ToTokens, kind: NodeKind) -> bool {
        let tokens = node.to_token_stream();
        let test_only = leading_attributes(tokens.clone())
            .into_iter()
            .any(is_test_only_attribute);
        if test_only {
            let (start, end) = node_range(tokens);
            self.removed.push(Removed { kind, start, end });
        }
        !test_only
    }

    fn retain_items(&mut self, items: &mut Vec<Item>) {
        for item in std::mem::take(items) {
            if !self.keeps(&item, NodeKind::Item) {
                continue;
            }
            match item {
                Item::Use(item_use) => self.uses.push(item_use),
                other => items.push(other),
            }
        }
    }

    fn retain_nodes<T: ToTokens>(&mut self, nodes: &mut Vec<T>, kind: NodeKind) {
        for node in std::mem::take(nodes) {
            if self.keeps(&node, kind) {
                nodes.push(node);
            }
        }
    }

    fn retain_punctuated<T: ToTokens, P>(&mut self, nodes: &mut Punctuated<T, P>, kind: NodeKind) {
        let old = std::mem::take(nodes);
        *nodes = old.into_pairs().filter(|pair| self.keeps(pair.value(), kind)).collect();
    }
}

impl VisitMut for Strip {
    fn visit_file_mut(&mut self, node: &mut syn::File) {
        self.retain_items(&mut node.items);
        visit_mut::visit_file_mut(self, node);
    }

    fn visit_item_mod_mut(&mut self, node: &mut syn::ItemMod) {
        if let Some((_, items)) = &mut node.content {
            self.retain_items(items);
        }
        visit_mut::visit_item_mod_mut(self, node);
    }

    fn visit_block_mut(&mut self, node: &mut syn::Block) {
        for stmt in std::mem::take(&mut node.stmts) {
            if !self.keeps(&stmt, NodeKind::Statement) {
                continue;
            }
            match stmt {
                Stmt::Item(Item::Use(item_use)) => self.uses.push(item_use),
                other => node.stmts.push(other),
            }
        }
        visit_mut::visit_block_mut(self, node);
    }

    fn visit_item_impl_mut(&mut self, node: &mut syn::ItemImpl) {
        self.retain_nodes(&mut node.items, NodeKind::ImplItem);
        visit_mut::visit_item_impl_mut(self, node);
    }

    fn visit_item_trait_mut(&mut self, node: &mut syn::ItemTrait) {
        self.retain_nodes(&mut node.items, NodeKind::TraitItem);
        visit_mut::visit_item_trait_mut(self, node);
    }

    fn visit_item_foreign_mod_mut(&mut self, node: &mut syn::ItemForeignMod) {
        self.retain_nodes(&mut node.items, NodeKind::ForeignItem);
        visit_mut::visit_item_foreign_mod_mut(self, node);
    }

    fn visit_fields_named_mut(&mut self, node: &mut syn::FieldsNamed) {
        self.retain_punctuated(&mut node.named, NodeKind::Field);
        visit_mut::visit_fields_named_mut(self, node);
    }

    fn visit_fields_unnamed_mut(&mut self, node: &mut syn::FieldsUnnamed) {
        self.retain_punctuated(&mut node.unnamed, NodeKind::TupleField);
        visit_mut::visit_fields_unnamed_mut(self, node);
    }

    fn visit_item_enum_mut(&mut self, node: &mut syn::ItemEnum) {
        self.retain_punctuated(&mut node.variants, NodeKind::Variant);
        visit_mut::visit_item_enum_mut(self, node);
    }

    fn visit_expr_match_mut(&mut self, node: &mut syn::ExprMatch) {
        self.retain_nodes(&mut node.arms, NodeKind::Arm);
        visit_mut::visit_expr_match_mut(self, node);
    }

    fn visit_expr_struct_mut(&mut self, node: &mut syn::ExprStruct) {
        self.retain_punctuated(&mut node.fields, NodeKind::FieldValue);
        visit_mut::visit_expr_struct_mut(self, node);
    }

    fn visit_pat_struct_mut(&mut self, node: &mut syn::PatStruct) {
        self.retain_punctuated(&mut node.fields, NodeKind::FieldPattern);
        visit_mut::visit_pat_struct_mut(self, node);
    }
}

#[derive(Default)]
struct Survey {
    angles: Angles,
    kept_test_attributes: Vec<Position>,
    modules: Vec<ModuleDeclaration>,
    inline_parents: Vec<String>,
    verbatim_lines: Vec<usize>,
}

impl Survey {
    fn verbatim(&mut self, tokens: &TokenStream) {
        let line = tokens
            .clone()
            .into_iter()
            .next()
            .map_or(0, |tree| tree.span().start().line);
        self.verbatim_lines.push(line);
        self.unparsed(tokens.clone());
    }

    fn unparsed(&mut self, tokens: TokenStream) {
        for token in flatten(tokens) {
            if matches!(token.text.as_str(), "<" | "<=" | ">" | ">=") {
                self.angles.unparsed.insert(token.position());
            }
        }
    }
}

fn path_attribute(attributes: &[syn::Attribute]) -> Option<String> {
    attributes.iter().find_map(|attribute| {
        let Meta::NameValue(name_value) = &attribute.meta else {
            return None;
        };
        if !name_value.path.is_ident("path") {
            return None;
        }
        match &name_value.value {
            Expr::Lit(literal) => match &literal.lit {
                Lit::Str(text) => Some(text.value()),
                _ => None,
            },
            _ => None,
        }
    })
}

impl<'ast> Visit<'ast> for Survey {
    fn visit_attribute(&mut self, node: &'ast syn::Attribute) {
        if is_test_only_attribute(node.meta.to_token_stream()) {
            let start = node.span().start();
            self.kept_test_attributes.push((start.line, start.column));
        }
        visit::visit_attribute(self, node);
    }

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        if matches!(node.op, BinOp::Lt(_) | BinOp::Le(_) | BinOp::Gt(_) | BinOp::Ge(_))
            && let Some(operator) = flatten(node.op.to_token_stream()).first()
        {
            self.angles.comparisons.insert(operator.position());
        }
        visit::visit_expr_binary(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        self.unparsed(node.tokens.clone());
        visit::visit_macro(self, node);
    }

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if node.content.is_some() {
            self.inline_parents.push(node.ident.to_string());
            visit::visit_item_mod(self, node);
            self.inline_parents.pop();
        } else {
            self.modules.push(ModuleDeclaration {
                inline_parents: self.inline_parents.clone(),
                name: node.ident.to_string(),
                path_attribute: path_attribute(&node.attrs),
            });
            visit::visit_item_mod(self, node);
        }
    }

    fn visit_item(&mut self, node: &'ast Item) {
        if let Item::Verbatim(tokens) = node {
            self.verbatim(tokens);
        }
        visit::visit_item(self, node);
    }

    fn visit_impl_item(&mut self, node: &'ast syn::ImplItem) {
        if let syn::ImplItem::Verbatim(tokens) = node {
            self.verbatim(tokens);
        }
        visit::visit_impl_item(self, node);
    }

    fn visit_trait_item(&mut self, node: &'ast syn::TraitItem) {
        if let syn::TraitItem::Verbatim(tokens) = node {
            self.verbatim(tokens);
        }
        visit::visit_trait_item(self, node);
    }

    fn visit_foreign_item(&mut self, node: &'ast syn::ForeignItem) {
        if let syn::ForeignItem::Verbatim(tokens) = node {
            self.verbatim(tokens);
        }
        visit::visit_foreign_item(self, node);
    }

    fn visit_expr(&mut self, node: &'ast Expr) {
        if let Expr::Verbatim(tokens) = node {
            self.verbatim(tokens);
        }
        visit::visit_expr(self, node);
    }

    fn visit_type(&mut self, node: &'ast syn::Type) {
        if let syn::Type::Verbatim(tokens) = node {
            self.verbatim(tokens);
        }
        visit::visit_type(self, node);
    }

    fn visit_pat(&mut self, node: &'ast syn::Pat) {
        if let syn::Pat::Verbatim(tokens) = node {
            self.verbatim(tokens);
        }
        visit::visit_pat(self, node);
    }
}

#[derive(Default)]
struct TestAttributes(Vec<Position>);

impl<'ast> Visit<'ast> for TestAttributes {
    fn visit_attribute(&mut self, node: &'ast syn::Attribute) {
        if is_test_only_attribute(node.meta.to_token_stream()) {
            let start = node.span().start();
            self.0.push((start.line, start.column));
        }
    }
}

/// Positions of all test-only attributes of `source`, read from the parsed
/// file before any node is removed.
pub(crate) fn test_only_attributes(source: &str) -> Vec<Position> {
    let mut found = TestAttributes::default();
    if let Ok(file) = syn::parse_file(source) {
        found.visit_file(&file);
    }
    found.0
}

/// Parses `source` and returns its production code. An `Err` is the parser's
/// message with the line of the error.
pub(crate) fn parse_production(source: &str) -> Result<ParsedFile, String> {
    let mut file = syn::parse_file(source).map_err(|err| {
        let start = err.span().start();
        format!("line {}: {err}", start.line)
    })?;

    let mut strip = Strip::default();
    strip.visit_file_mut(&mut file);

    let mut survey = Survey::default();
    survey.visit_file(&file);
    for item_use in &strip.uses {
        survey.visit_item_use(item_use);
    }

    Ok(ParsedFile {
        file,
        uses: strip.uses,
        removed: strip.removed,
        kept_test_attributes: survey.kept_test_attributes,
        angles: survey.angles,
        modules: survey.modules,
        verbatim_lines: survey.verbatim_lines,
    })
}
