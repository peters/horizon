//! Conversion of person and agent [`RawParagraph`] sequences into Horizon
//! Markdown and bounded [`Node`]s.

use crate::markdown::parse::{allowed_https_link, truncate_utf8};
use crate::markdown::{self, write};
use crate::model::{DocumentLimits, Inline, InlineStyle, Node};
use crate::reader::layout::{CODE_MARK, QUOTE_BAR};
use crate::reader::{RawInlineRun, RawParagraph};

use super::table::format_table_paragraph;

/// Convert a person turn's paragraphs into plain escaped [`Node`]s, preserving
/// line breaks and preventing any Markdown structure injection.
#[must_use]
pub(crate) fn person_nodes(paragraphs: &[RawParagraph]) -> Vec<Node> {
    let mut md_blocks = Vec::with_capacity(paragraphs.len());
    for para in paragraphs.iter().take(DocumentLimits::MAX_NODES_PER_CONTAINER) {
        let escaped = markdown::escape(&para.text);
        if !escaped.is_empty() {
            md_blocks.push(escaped);
        }
    }
    if md_blocks.is_empty() {
        return Vec::new();
    }
    let md = md_blocks.join("\n\n");
    markdown::to_nodes(&md, &DocumentLimits)
}

/// Convert an agent turn's paragraphs into structured [`Node`]s through Horizon
/// Markdown (`markdown::write` + `markdown::to_nodes`).
#[must_use]
pub(crate) fn agent_nodes(paragraphs: &[RawParagraph], is_monospace: bool) -> Vec<Node> {
    if paragraphs.is_empty() {
        return Vec::new();
    }
    if is_monospace {
        let mut code = String::new();
        for (idx, para) in paragraphs
            .iter()
            .take(DocumentLimits::MAX_NODES_PER_CONTAINER)
            .enumerate()
        {
            if idx > 0 {
                code.push_str("\n\n");
            }
            append_stripped_code(&mut code, &para.text);
        }
        let md = write::code_block(None, &code);
        return markdown::to_nodes(&md, &DocumentLimits);
    }

    let mut md_blocks: Vec<String> = Vec::with_capacity(paragraphs.len());
    let mut idx = 0usize;
    let limit = paragraphs.len().min(DocumentLimits::MAX_NODES_PER_CONTAINER);

    while idx < limit {
        let para = &paragraphs[idx];
        if para.text.starts_with(CODE_MARK) {
            let mut code = String::new();
            while idx < limit && paragraphs[idx].text.starts_with(CODE_MARK) {
                if !code.is_empty() {
                    code.push_str("\n\n");
                }
                append_stripped_code(&mut code, &paragraphs[idx].text);
                idx += 1;
            }
            let (language, body) = extract_explicit_fence(&code);
            md_blocks.push(write::code_block(language, body));
            continue;
        }

        if para.text.starts_with(QUOTE_BAR) {
            let mut quote_parts = Vec::new();
            while idx < limit && paragraphs[idx].text.starts_with(QUOTE_BAR) {
                let inner = format_quoted_paragraph(&paragraphs[idx], 1);
                if !inner.is_empty() {
                    quote_parts.push(inner);
                }
                idx += 1;
            }
            if !quote_parts.is_empty() {
                md_blocks.push(write::quote(&quote_parts.join("\n\n")));
            }
            continue;
        }

        if para.text.starts_with('|') {
            if let Some(table_md) = format_table_paragraph(para) {
                md_blocks.push(table_md);
            } else {
                let fallback = format_prose_range(para, 0);
                if !fallback.is_empty() {
                    md_blocks.push(fallback);
                }
            }
            idx += 1;
            continue;
        }

        let prose_md = format_prose_range(para, 0);
        if !prose_md.is_empty() {
            md_blocks.push(prose_md);
        }
        idx += 1;
    }

    if md_blocks.is_empty() {
        return Vec::new();
    }
    let md = md_blocks.join("\n\n");
    markdown::to_nodes(&md, &DocumentLimits)
}

fn format_quoted_paragraph(para: &RawParagraph, depth: usize) -> String {
    let mut body_start = QUOTE_BAR.len_utf8();
    let mut extra_depth = 0usize;

    while body_start < para.text.len() {
        let rest = &para.text[body_start..];
        let trimmed = rest.trim_start_matches(' ');
        let ws = rest.len() - trimmed.len();
        if trimmed.starts_with(QUOTE_BAR) {
            body_start += ws + QUOTE_BAR.len_utf8();
            if para.text.as_bytes().get(body_start) == Some(&b' ') {
                body_start += 1;
            }
            if depth + extra_depth < DocumentLimits::MAX_NESTING_DEPTH {
                extra_depth += 1;
            }
        } else {
            break;
        }
    }

    let mut md = format_prose_range(para, body_start);
    for _ in 0..extra_depth {
        md = write::quote(&md);
    }
    md
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Bullet,
    Ordered(u64),
    Task,
}

enum ClassifiedLine {
    Plain {
        start: usize,
        end: usize,
    },
    ListItem {
        indent: usize,
        kind: ListKind,
        checked: Option<bool>,
        body_start: usize,
        body_end: usize,
    },
}

fn format_prose_range(para: &RawParagraph, body_start: usize) -> String {
    let Some(body) = para.text.get(body_start..) else {
        return String::new();
    };
    let mut classified = Vec::new();
    let mut line_start = body_start;
    for raw_line in body.split('\n').take(DocumentLimits::MAX_NODES_PER_CONTAINER) {
        let line_end = line_start + raw_line.len();
        classified.push(classify_line(raw_line, line_start, line_end));
        line_start = line_end + 1;
    }

    let mut sections: Vec<String> = Vec::new();
    let mut idx = 0usize;
    while idx < classified.len() {
        match &classified[idx] {
            ClassifiedLine::Plain { .. } => {
                let mut runs: Vec<Inline> = Vec::new();
                let mut first_line = true;
                while idx < classified.len() {
                    let ClassifiedLine::Plain { start, end } = classified[idx] else {
                        break;
                    };
                    if !first_line {
                        runs.push(Inline {
                            text: String::from("\n"),
                            style: InlineStyle::NONE,
                            link: None,
                        });
                    }
                    first_line = false;
                    runs.extend(convert_runs(para.runs_in(start, end, false)));
                    idx += 1;
                }
                let md = write::paragraph(&runs);
                if !md.is_empty() {
                    sections.push(md);
                }
            }
            ClassifiedLine::ListItem { .. } => {
                let start = idx;
                while idx < classified.len() && matches!(classified[idx], ClassifiedLine::ListItem { .. }) {
                    idx += 1;
                }
                let list_md = format_list_slice(para, &classified[start..idx], 0);
                if !list_md.is_empty() {
                    sections.push(list_md);
                }
            }
        }
    }

    sections.join("\n\n")
}

fn format_list_slice(para: &RawParagraph, lines: &[ClassifiedLine], depth: usize) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let min_indent = lines
        .iter()
        .filter_map(|line| match line {
            ClassifiedLine::ListItem { indent, .. } => Some(*indent),
            ClassifiedLine::Plain { .. } => None,
        })
        .min()
        .unwrap_or(0);

    let mut groups: Vec<String> = Vec::new();
    let mut idx = 0usize;

    while idx < lines.len() {
        let ClassifiedLine::ListItem { kind: group_kind, .. } = lines[idx] else {
            idx += 1;
            continue;
        };

        let mut bullet_items: Vec<String> = Vec::new();
        let mut ordered_items: Vec<String> = Vec::new();
        let mut task_items: Vec<(bool, String)> = Vec::new();
        let ordered_start = match group_kind {
            ListKind::Ordered(n) => n,
            ListKind::Bullet | ListKind::Task => 1,
        };

        while idx < lines.len() {
            let ClassifiedLine::ListItem {
                indent,
                kind,
                checked,
                body_start,
                body_end,
            } = lines[idx]
            else {
                break;
            };
            if indent != min_indent || !same_list_family(group_kind, kind) {
                break;
            }

            let runs = convert_runs(para.runs_in(body_start, body_end, false));
            let mut item_md = write::paragraph(&runs);
            idx += 1;

            let child_start = idx;
            while idx < lines.len() {
                let ClassifiedLine::ListItem {
                    indent: next_indent, ..
                } = lines[idx]
                else {
                    break;
                };
                if next_indent > min_indent {
                    idx += 1;
                } else {
                    break;
                }
            }

            if child_start < idx && depth + 1 < DocumentLimits::MAX_NESTING_DEPTH {
                let child_md = format_list_slice(para, &lines[child_start..idx], depth + 1);
                if !child_md.is_empty() {
                    if !item_md.is_empty() {
                        item_md.push('\n');
                    }
                    item_md.push_str(&child_md);
                }
            }

            match group_kind {
                ListKind::Bullet => bullet_items.push(item_md),
                ListKind::Ordered(_) => ordered_items.push(item_md),
                ListKind::Task => task_items.push((checked.unwrap_or(false), item_md)),
            }
        }

        let group_md = match group_kind {
            ListKind::Bullet => write::bullet_list(&bullet_items),
            ListKind::Ordered(_) => write::ordered_list(ordered_start, &ordered_items),
            ListKind::Task => write::task_list(&task_items),
        };
        if !group_md.is_empty() {
            groups.push(group_md);
        }
    }

    groups.join("\n\n")
}

fn same_list_family(a: ListKind, b: ListKind) -> bool {
    matches!(
        (a, b),
        (ListKind::Bullet, ListKind::Bullet)
            | (ListKind::Task, ListKind::Task)
            | (ListKind::Ordered(_), ListKind::Ordered(_))
    )
}

fn classify_line(raw_line: &str, line_start: usize, line_end: usize) -> ClassifiedLine {
    let indent = raw_line.bytes().take_while(|&b| b == b' ').count();
    let trimmed = &raw_line[indent..];

    for prefix in ["- ", "• ", "◦ "] {
        if let Some(after_bullet) = trimmed.strip_prefix(prefix) {
            let after_offset = line_start + indent + prefix.len();
            if let Some((checked, task_prefix_len)) = strip_task_marker(after_bullet) {
                return ClassifiedLine::ListItem {
                    indent,
                    kind: ListKind::Task,
                    checked: Some(checked),
                    body_start: after_offset + task_prefix_len,
                    body_end: line_end,
                };
            }
            return ClassifiedLine::ListItem {
                indent,
                kind: ListKind::Bullet,
                checked: None,
                body_start: after_offset,
                body_end: line_end,
            };
        }
    }

    let digits_len = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len > 0
        && trimmed[digits_len..].starts_with(". ")
        && let Ok(number) = trimmed[..digits_len].parse::<u64>()
    {
        return ClassifiedLine::ListItem {
            indent,
            kind: ListKind::Ordered(number),
            checked: None,
            body_start: line_start + indent + digits_len + 2,
            body_end: line_end,
        };
    }

    ClassifiedLine::Plain {
        start: line_start,
        end: line_end,
    }
}

fn strip_task_marker(text: &str) -> Option<(bool, usize)> {
    const MARKERS: &[(&str, bool)] = &[
        ("[ ] ", false),
        ("[x] ", true),
        ("[X] ", true),
        ("☐ ", false),
        ("☑ ", true),
    ];
    for &(prefix, checked) in MARKERS {
        if text.starts_with(prefix) {
            return Some((checked, prefix.len()));
        }
    }
    None
}

fn convert_runs(runs: Vec<RawInlineRun>) -> Vec<Inline> {
    runs.into_iter()
        .take(DocumentLimits::MAX_INLINES_PER_SPAN)
        .map(|run| Inline {
            text: truncate_utf8(&run.text, DocumentLimits::MAX_TEXT_BYTES).to_owned(),
            style: run.style,
            link: run.link_uri.as_deref().and_then(allowed_https_link).map(str::to_owned),
        })
        .collect()
}

fn append_stripped_code(out: &mut String, text: &str) {
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if let Some(pos) = line.find(CODE_MARK) {
            out.push_str(&line[..pos]);
            out.push_str(&line[pos + CODE_MARK.len_utf8()..]);
        } else {
            out.push_str(line);
        }
    }
}

/// Extract an explicit fence language only when the code block begins with a
/// Markdown fence delimiter line (` ```lang ` or ` ~~~lang `). Never guesses a
/// language from code content.
fn extract_explicit_fence(code: &str) -> (Option<&str>, &str) {
    let Some((first_line, rest)) = code.split_once('\n') else {
        return (None, code);
    };
    let trimmed_first = first_line.trim();
    let Some(fence_ch) = trimmed_first.chars().next().filter(|&ch| ch == '`' || ch == '~') else {
        return (None, code);
    };
    let fence_len = trimmed_first.bytes().take_while(|&b| b == fence_ch as u8).count();
    if fence_len < 3 {
        return (None, code);
    }
    let info = trimmed_first[fence_len..].trim();
    if info.contains('`') {
        return (None, code);
    }
    let language = info.split_whitespace().next().filter(|s| !s.is_empty());

    let body = if let Some((before_last, last_line)) = rest.rsplit_once('\n') {
        if is_closing_fence(last_line, fence_ch, fence_len) {
            before_last
        } else {
            rest
        }
    } else if is_closing_fence(rest, fence_ch, fence_len) {
        ""
    } else {
        rest
    };

    (language, body)
}

fn is_closing_fence(line: &str, fence_ch: char, min_len: usize) -> bool {
    let trimmed = line.trim();
    let count = trimmed.bytes().take_while(|&b| b == fence_ch as u8).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}
