//! Report of a finished teammate agent: text in a document, an event for a client.
//!
//! The reader proves the report by the paint of the program. The block stays
//! agent text, and only its first span has a mark without a visible effect.
//! A client gets the marked block as one tool event, and an away device makes
//! the same text of that event again.

use super::prose;
use crate::model::{AGENT_REPORT_TOOL_NAME, BlockBody, Inline, InlineStyle, Node, ToolCall};
use crate::reader::raw::RawParagraph;

const FIRST_WORD: &str = "Teammate ";
const OUTCOME: &str = "finished";

/// Mark the text of a proved report. Text of another form gets no mark.
pub(super) fn mark(nodes: &mut [Node]) {
    if name_and_text(nodes).is_some()
        && let Some(Node::Paragraph(runs)) = nodes.first_mut()
    {
        runs[0].style = InlineStyle::AGENT_REPORT;
    }
}

/// The event for a client, when `body` is the marked report of a finished agent.
///
/// The argument is the name of the agent, and the preview is the start of its report.
#[must_use]
pub fn agent_report_tool_call(body: &BlockBody) -> Option<ToolCall> {
    let BlockBody::Agent(nodes) = body else {
        return None;
    };
    let Some(Node::Paragraph(runs)) = nodes.first() else {
        return None;
    };
    if runs.first()?.style != InlineStyle::AGENT_REPORT {
        return None;
    }
    let (name, text) = name_and_text(nodes)?;
    Some(ToolCall {
        name: AGENT_REPORT_TOOL_NAME.to_owned(),
        argument: name,
        preview: if text.is_empty() { Vec::new() } else { vec![text] },
    })
}

/// The agent text of an event that [`agent_report_tool_call`] made.
///
/// Calls of another form give `None` and stay a tool run.
#[must_use]
pub fn agent_report_from_tool_calls(calls: &[ToolCall]) -> Option<BlockBody> {
    let [call] = calls else {
        return None;
    };
    if call.name != AGENT_REPORT_TOOL_NAME || call.preview.len() > 1 {
        return None;
    }
    let text = call.preview.first().map_or("", String::as_str);
    if text.contains(char::is_control) {
        return None;
    }
    let paragraph = RawParagraph::plain(format!("{OUTCOME} {text}").trim_end());
    let mut nodes = prose::agent_nodes(&[paragraph], false, &mut 0).nodes;
    let [Node::Paragraph(runs)] = nodes.as_mut_slice() else {
        return None;
    };
    runs.first_mut()?.text.insert(0, ' ');
    let plain = |text: &str, style| Inline {
        text: text.to_owned(),
        style,
        link: None,
    };
    runs.splice(
        0..0,
        [
            plain(FIRST_WORD, InlineStyle::NONE),
            plain(&call.argument, InlineStyle::BOLD),
        ],
    );
    mark(&mut nodes);
    let body = BlockBody::Agent(nodes);
    let made = agent_report_tool_call(&body)?;
    (made.argument == call.argument).then_some(body)
}

/// Read the name of the agent and the text of its report, each as one row.
///
/// A narrow terminal divides them: a long name has a part per row, and the
/// reader shows a report of more than one row as preformatted text. The space
/// after the name can have the style of the name and is not a part of it.
fn name_and_text(nodes: &[Node]) -> Option<(String, String)> {
    let (runs, rows) = match nodes {
        [Node::Paragraph(runs)] => (runs, ""),
        [
            Node::Paragraph(runs),
            Node::Code {
                language: None, text, ..
            },
        ] => (runs, text.as_str()),
        _ => return None,
    };
    let (first, mut rest) = runs.split_first()?;
    if first.text != FIRST_WORD {
        return None;
    }
    let mut name = String::new();
    while let [part, after @ ..] = rest
        && part.style == InlineStyle::BOLD
        && !name.ends_with(' ')
    {
        name.push_str(&part.text);
        rest = match after {
            [gap, next @ ..] if gap.text.trim().is_empty() => next,
            _ => after,
        };
    }
    let name = name.trim_end_matches(' ');
    let is_name =
        name.len() > 1 && name.starts_with('@') && !name.contains(|c: char| c.is_whitespace() || c.is_control());
    if !is_name || !rest.first()?.style.is_empty() {
        return None;
    }
    let words = marked_text(rest);
    let text = words.trim_start().strip_prefix(OUTCOME)?;
    if !text.is_empty() && !text.starts_with(char::is_whitespace) {
        return None;
    }
    let text: Vec<&str> = text.split_whitespace().chain(rows.split_whitespace()).collect();
    Some((name.to_owned(), text.join(" ")))
}

/// Write the runs with the marks that the reader of agent text reads.
fn marked_text(runs: &[Inline]) -> String {
    let mut out = String::new();
    for run in runs {
        let marks = [
            (run.style.is_strikethrough(), "~~"),
            (run.style.is_bold(), "**"),
            (run.style.is_italic(), "*"),
            (run.style.is_code(), "`"),
        ];
        let is_link = run.link.as_ref().is_some_and(|link| *link != run.text);
        out.extend(marks.iter().filter(|mark| mark.0).map(|mark| mark.1));
        if is_link {
            out.push('[');
        }
        out.push_str(&run.text);
        if let Some(link) = run.link.as_ref().filter(|_| is_link) {
            out.push_str("](");
            out.push_str(link);
            out.push(')');
        }
        out.extend(marks.iter().rev().filter(|mark| mark.0).map(|mark| mark.1));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the document decides here. The reader has its own test of the same
    /// space, so each of the two places needs its own rule.
    fn event_name(bold: &[&str], words: &str) -> Option<String> {
        let inline = |text: &str, style| Inline {
            text: text.to_owned(),
            style,
            link: None,
        };
        let mut runs = vec![inline(FIRST_WORD, InlineStyle::NONE)];
        runs.extend(bold.iter().map(|part| inline(part, InlineStyle::BOLD)));
        runs.push(inline(words, InlineStyle::NONE));
        let mut nodes = vec![Node::Paragraph(runs)];
        mark(&mut nodes);
        agent_report_tool_call(&BlockBody::Agent(nodes)).map(|call| call.argument)
    }

    #[test]
    fn the_document_accepts_the_space_after_the_name_in_the_style_of_the_name() {
        let name = Some("@buoy-reader".to_owned());
        assert_eq!(event_name(&["@buoy-reader"], " finished"), name);
        assert_eq!(event_name(&["@buoy-reader "], "finished"), name);
        assert_eq!(event_name(&["@buoy-", "reader "], "finished"), name);
        for bold in [
            &["@buoy reader "][..],
            &["@buoy ", "reader "],
            &[" @buoy-reader "],
            &["@buoy-reader\u{a0}"],
            &["@ "],
        ] {
            assert_eq!(event_name(bold, "finished"), None, "{bold:?}");
        }
    }
}
