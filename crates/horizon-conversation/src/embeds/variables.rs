//! The shell variables that a tool command sets in its own text.
//!
//! Only literal text is used: no environment, no command output and no filesystem.

use std::rc::Rc;

use crate::model::DocumentLimits;

/// More names than this in one command are not kept, so a long command stays cheap to scan.
const MAX_VARIABLES: usize = 32;

/// A name and its value; `None` is a value that the text does not give.
type Variable<'a> = (&'a str, Option<Rc<str>>);

/// The variables of a command up to the current token. A copy for a subshell is cheap.
#[derive(Clone, Debug, Default)]
pub(super) struct ShellVariables<'a>(Rc<Vec<Variable<'a>>>);

impl<'a> ShellVariables<'a> {
    /// Keep `name=value`. A value that the text does not give literally makes the name unknown.
    pub(super) fn assign(&mut self, name: &'a str, value: &str) {
        let literal = value.trim_end_matches([';', '&', '|', ')']);
        let literal = ['\'', '"']
            .iter()
            .find_map(|quote| literal.strip_prefix(*quote)?.strip_suffix(*quote))
            .unwrap_or(literal);
        let value = (!literal.contains(['\'', '"']))
            .then(|| self.expand(literal))
            .flatten()
            .map(Rc::from);
        let variables = Rc::make_mut(&mut self.0);
        if let Some(entry) = variables.iter_mut().find(|(known, _)| *known == name) {
            entry.1 = value;
        } else if variables.len() < MAX_VARIABLES {
            variables.push((name, value));
        }
    }

    /// `text` with each `$NAME` and `${NAME}` replaced, or `None` when a part is not known.
    pub(super) fn expand(&self, text: &str) -> Option<String> {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(['$', '`']) {
            out.push_str(&rest[..at]);
            let reference = rest[at..].strip_prefix('$')?;
            let (name, after) = split_reference(reference)?;
            out.push_str(self.value(name, out.is_empty(), after)?);
            if out.len() > DocumentLimits::MAX_ASSET_REF_BYTES {
                return None;
            }
            rest = after;
        }
        out.push_str(rest);
        Some(out)
    }

    fn value(&self, name: &str, at_start: bool, after: &str) -> Option<&str> {
        match self.0.iter().find(|(known, _)| *known == name) {
            Some((_, value)) => value.as_deref(),
            None if name == "HOME" && at_start && (after.is_empty() || after.starts_with('/')) => Some("~"),
            None => None,
        }
    }
}

/// Split `NAME=value` into its two parts.
pub(super) fn split_assignment(token: &str) -> Option<(&str, &str)> {
    let (name, value) = token.split_once('=')?;
    (name_length(name) == name.len() && !name.is_empty()).then_some((name, value))
}

fn split_reference(text: &str) -> Option<(&str, &str)> {
    if let Some(braced) = text.strip_prefix('{') {
        let (name, after) = braced.split_once('}')?;
        return (name_length(name) == name.len() && !name.is_empty()).then_some((name, after));
    }
    let end = name_length(text);
    (end > 0).then(|| text.split_at(end))
}

/// The number of bytes at the start of `text` that make a shell variable name.
fn name_length(text: &str) -> usize {
    if text.starts_with(|first: char| first.is_ascii_digit()) {
        return 0;
    }
    text.find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .unwrap_or(text.len())
}
