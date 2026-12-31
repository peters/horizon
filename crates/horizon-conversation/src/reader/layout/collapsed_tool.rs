//! The one-line summary of a tool that the program shows closed.

use crate::reader::common::trim_spaces;

pub(in crate::reader) const COLLAPSED_TOOL_VERBS: &[&str] = &[
    "Analyzed",
    "Analyzing",
    "Called",
    "Calling",
    "Checked",
    "Checking",
    "Created",
    "Creating",
    "Deleted",
    "Deleting",
    "Edited",
    "Editing",
    "Explored",
    "Exploring",
    "Fetched",
    "Fetching",
    "Finding",
    "Found",
    "Listed",
    "Listing",
    "Patched",
    "Patching",
    "Ran",
    "Read",
    "Reading",
    "Running",
    "Searched",
    "Searching",
    "Updated",
    "Updating",
    "Viewed",
    "Viewing",
    "Waited",
    "Waiting",
    "Writing",
    "Wrote",
];

/// Detect a collapsed one-line tool summary such as `Read 1 file (ctrl+o to expand)`.
#[must_use]
pub(crate) fn collapsed_tool(plain: &str) -> Option<(String, String)> {
    let t = trim_spaces(plain);
    let body = trim_spaces(t.strip_suffix("(ctrl+o to expand)")?);
    if t.starts_with(['…', '+']) {
        return None;
    }
    if let Some(calls) = body.strip_prefix("Did not run ") {
        let counts = calls.starts_with(char::is_numeric);
        return counts.then(|| ("Did not run".to_owned(), calls.to_owned()));
    }
    let mut parts = body.splitn(2, ' ');
    let name = parts.next()?.trim();
    let is_tool_head = COLLAPSED_TOOL_VERBS.contains(&name) || crate::reader::claude::is_known_tool_name(name);
    if !is_tool_head {
        return None;
    }
    let arg = parts.next().map_or_else(String::new, str::to_owned);
    Some((name.to_owned(), arg))
}
