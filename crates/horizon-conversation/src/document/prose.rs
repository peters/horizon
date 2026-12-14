//! Conversion of person and agent [`RawParagraph`] sequences into Horizon
//! Markdown and bounded [`Node`]s.

mod heading;
mod prompt_links;
mod reply_links;

use std::collections::HashSet;
use std::ops::Range;

use crate::embeds::{self, SentFileSpan};
use crate::markdown::{self, write};
use crate::model::{AgentKind, AssetRef, CodeToken, DocumentLimits, Inline, InlineStyle, Node};
use crate::reader::RawParagraph;
use crate::reader::layout::{CODE_MARK, QUOTE_BAR};

use self::reply_links::convert_runs;

use super::table::format_table_paragraph;
use super::trim_embeds_recursive;

/// Keep person text literal, with explicit prompt links and file markers.
#[must_use]
pub(crate) fn person_nodes(agent: AgentKind, paragraphs: &[RawParagraph], max_embeds: usize) -> Vec<Node> {
    let embed_limit = max_embeds.min(DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    let mut nodes: Vec<Node> = Vec::new();
    let mut md_blocks: Vec<String> = Vec::with_capacity(paragraphs.len());
    let mut remaining_raw_text = String::new();
    let mut seen_assets: HashSet<String> = HashSet::new();
    let mut emitted_embeds = 0usize;

    for para in paragraphs.iter().take(DocumentLimits::MAX_NODES_PER_CONTAINER) {
        let marker_text = para.marker_text(0..para.text.len());
        let has_sent_marker = embed_limit > emitted_embeds
            && marker_text.contains('[')
            && marker_text.contains('(')
            && marker_text.split('\n').any(|line| {
                embeds::split_sent_file_spans_in_line(line, embed_limit - emitted_embeds)
                    .iter()
                    .any(|seg| matches!(seg, SentFileSpan::Embed { .. }))
            });

        if !has_sent_marker {
            let whole = 0..para.text.len();
            push_person_text(para, whole, &mut remaining_raw_text, &mut md_blocks, &mut nodes);
            continue;
        }

        // A file splits one paragraph. Keep the original byte offsets on both sides.
        let mut pending: Option<Range<usize>> = None;
        let mut line_start = 0;
        for line in marker_text.split('\n').take(DocumentLimits::MAX_NODES_PER_CONTAINER) {
            let budget = embed_limit.saturating_sub(emitted_embeds);
            for seg in embeds::split_sent_file_spans_in_line(line, budget) {
                match seg {
                    SentFileSpan::Prose(range) => {
                        let start = line_start + range.start;
                        pending.get_or_insert(start..start).end = line_start + range.end;
                    }
                    SentFileSpan::Embed { embed, .. } => {
                        if let Some(range) = pending.take() {
                            push_person_text(para, range, &mut remaining_raw_text, &mut md_blocks, &mut nodes);
                        }
                        flush_md_blocks(&mut md_blocks, &mut nodes);
                        if emitted_embeds < embed_limit && nodes.len() < DocumentLimits::MAX_NODES_PER_CONTAINER {
                            seen_assets.insert(embed.asset.as_str().to_owned());
                            nodes.push(Node::Embed(embed));
                            emitted_embeds += 1;
                        }
                    }
                }
            }
            line_start += line.len() + 1;
        }
        if let Some(range) = pending {
            push_person_text(para, range, &mut remaining_raw_text, &mut md_blocks, &mut nodes);
        }
    }

    flush_md_blocks(&mut md_blocks, &mut nodes);

    let remaining_budget = embed_limit.saturating_sub(emitted_embeds);
    if remaining_budget > 0 && nodes.len() < DocumentLimits::MAX_NODES_PER_CONTAINER {
        for embed in embeds::find_embeds_in_attached_markers(agent, &remaining_raw_text, remaining_budget) {
            if nodes.len() >= DocumentLimits::MAX_NODES_PER_CONTAINER || emitted_embeds >= embed_limit {
                break;
            }
            if seen_assets.insert(embed.asset.as_str().to_owned()) {
                nodes.push(Node::Embed(embed));
                emitted_embeds += 1;
            }
        }
    }
    nodes
}

fn push_person_text(
    para: &RawParagraph,
    range: Range<usize>,
    remaining_raw_text: &mut String,
    md_blocks: &mut Vec<String>,
    nodes: &mut Vec<Node>,
) {
    let text = &para.text[range.clone()];
    if !remaining_raw_text.is_empty() {
        remaining_raw_text.push('\n');
    }
    remaining_raw_text.push_str(&para.marker_text(range.clone()));
    let escaped = markdown::escape(text);
    if escaped.is_empty() {
        return;
    }
    if !para.has_links() {
        md_blocks.push(escaped);
        return;
    }
    flush_md_blocks(md_blocks, nodes);
    let remaining = DocumentLimits::MAX_NODES_PER_CONTAINER.saturating_sub(nodes.len());
    if remaining == 0 {
        return;
    }
    let mut parsed = markdown::to_nodes(&escaped, &DocumentLimits);
    prompt_links::apply(para, range, &mut parsed);
    nodes.extend(parsed.into_iter().take(remaining));
}

fn flush_md_blocks(md_blocks: &mut Vec<String>, nodes: &mut Vec<Node>) {
    if md_blocks.is_empty() || nodes.len() >= DocumentLimits::MAX_NODES_PER_CONTAINER {
        md_blocks.clear();
        return;
    }
    let md = md_blocks.join("\n\n");
    md_blocks.clear();
    let remaining = DocumentLimits::MAX_NODES_PER_CONTAINER.saturating_sub(nodes.len());
    nodes.extend(markdown::to_nodes(&md, &DocumentLimits).into_iter().take(remaining));
}

fn flush_md_blocks_bounded(
    md_blocks: &mut Vec<String>,
    nodes: &mut Vec<Node>,
    block_embed_budget: &mut usize,
    doc_embed_budget: &mut usize,
) {
    if md_blocks.is_empty() || nodes.len() >= DocumentLimits::MAX_NODES_PER_CONTAINER {
        md_blocks.clear();
        return;
    }
    let md = md_blocks.join("\n\n");
    md_blocks.clear();
    let remaining = DocumentLimits::MAX_NODES_PER_CONTAINER.saturating_sub(nodes.len());
    let mut parsed: Vec<Node> = markdown::to_nodes(&md, &DocumentLimits)
        .into_iter()
        .take(remaining)
        .collect();
    trim_embeds_recursive(&mut parsed, block_embed_budget, doc_embed_budget);
    nodes.extend(parsed);
}

/// Converted nodes and sent-file assets emitted for one agent block.
pub(crate) struct AgentNodesResult {
    pub(crate) nodes: Vec<Node>,
    pub(crate) sent_files: Vec<AssetRef>,
}

struct SentFileBudget<'a> {
    block: &'a mut usize,
    doc: &'a mut usize,
    sent_files: &'a mut Vec<AssetRef>,
}

/// Convert an agent turn's paragraphs into structured [`Node`]s through Horizon
/// Markdown (`markdown::write` + `markdown::to_nodes`), extracting explicit
/// sent-file markers from non-code, non-quote prose paragraphs under the shared
/// per-block and per-document embed limits.
#[must_use]
pub(crate) fn agent_nodes(
    paragraphs: &[RawParagraph],
    is_monospace: bool,
    remaining_doc_embeds: &mut usize,
) -> AgentNodesResult {
    if paragraphs.is_empty() {
        return AgentNodesResult {
            nodes: Vec::new(),
            sent_files: Vec::new(),
        };
    }
    if is_monospace {
        return AgentNodesResult {
            nodes: agent_monospace_nodes(paragraphs),
            sent_files: Vec::new(),
        };
    }

    let mut nodes: Vec<Node> = Vec::new();
    let mut sent_files: Vec<AssetRef> = Vec::new();
    let mut md_blocks: Vec<String> = Vec::with_capacity(paragraphs.len());
    let mut block_embed_budget = (*remaining_doc_embeds).min(DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    let mut idx = 0usize;
    let limit = paragraphs.len().min(DocumentLimits::MAX_NODES_PER_CONTAINER);

    while idx < limit {
        let para = &paragraphs[idx];
        if para.text.starts_with(CODE_MARK) {
            append_code_paragraphs(
                paragraphs,
                &mut idx,
                limit,
                &mut md_blocks,
                &mut nodes,
                &mut block_embed_budget,
                remaining_doc_embeds,
            );
            continue;
        }

        if para.text.starts_with(QUOTE_BAR) {
            append_quote_paragraphs(paragraphs, &mut idx, limit, &mut md_blocks);
            continue;
        }

        if para.text.starts_with('|') {
            append_table_or_fallback(para, &mut md_blocks);
            idx += 1;
            continue;
        }

        if block_embed_budget > 0 && paragraph_has_sent_file_markers(para, block_embed_budget) {
            flush_md_blocks_bounded(
                &mut md_blocks,
                &mut nodes,
                &mut block_embed_budget,
                remaining_doc_embeds,
            );
            if block_embed_budget > 0 {
                let mut budget = SentFileBudget {
                    block: &mut block_embed_budget,
                    doc: remaining_doc_embeds,
                    sent_files: &mut sent_files,
                };
                append_prose_with_sent_file_markers(para, &mut nodes, &mut budget);
            } else {
                push_formatted_prose(para, &mut md_blocks);
            }
        } else {
            push_formatted_prose(para, &mut md_blocks);
        }
        idx += 1;
    }

    flush_md_blocks_bounded(
        &mut md_blocks,
        &mut nodes,
        &mut block_embed_budget,
        remaining_doc_embeds,
    );
    AgentNodesResult { nodes, sent_files }
}

fn agent_monospace_nodes(paragraphs: &[RawParagraph]) -> Vec<Node> {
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
    markdown::to_nodes(&md, &DocumentLimits)
}

fn append_code_paragraphs(
    paragraphs: &[RawParagraph],
    idx: &mut usize,
    limit: usize,
    md_blocks: &mut Vec<String>,
    nodes: &mut Vec<Node>,
    block_embed_budget: &mut usize,
    doc_embed_budget: &mut usize,
) {
    let mut code = String::new();
    let mut sgr_tokens: Vec<CodeToken> = Vec::new();
    while *idx < limit && paragraphs[*idx].text.starts_with(CODE_MARK) {
        if !code.is_empty() {
            code.push_str("\n\n");
        }
        append_stripped_code_with_tokens(&mut code, &mut sgr_tokens, &paragraphs[*idx]);
        *idx += 1;
    }
    let (language, body) = extract_explicit_fence(&code);
    if language.is_none() && !sgr_tokens.is_empty() {
        flush_md_blocks_bounded(md_blocks, nodes, block_embed_budget, doc_embed_budget);
        let md = write::code_block(None, body);
        let remaining = DocumentLimits::MAX_NODES_PER_CONTAINER.saturating_sub(nodes.len());
        for mut node in markdown::to_nodes(&md, &DocumentLimits).into_iter().take(remaining) {
            if let Node::Code {
                language: None,
                text,
                tokens,
            } = &mut node
                && tokens.is_empty()
            {
                *tokens = clamp_sgr_tokens(&sgr_tokens, text);
            }
            nodes.push(node);
        }
    } else {
        md_blocks.push(write::code_block(language, body));
    }
}

fn append_quote_paragraphs(paragraphs: &[RawParagraph], idx: &mut usize, limit: usize, md_blocks: &mut Vec<String>) {
    let mut quote_parts = Vec::new();
    while *idx < limit && paragraphs[*idx].text.starts_with(QUOTE_BAR) {
        let inner = format_quoted_paragraph(&paragraphs[*idx], 1);
        if !inner.is_empty() {
            quote_parts.push(inner);
        }
        *idx += 1;
    }
    if !quote_parts.is_empty() {
        md_blocks.push(write::quote(&quote_parts.join("\n\n")));
    }
}

fn append_table_or_fallback(para: &RawParagraph, md_blocks: &mut Vec<String>) {
    if let Some(table_md) = format_table_paragraph(para) {
        md_blocks.push(table_md);
    } else {
        push_formatted_prose(para, md_blocks);
    }
}

fn push_formatted_prose(para: &RawParagraph, md_blocks: &mut Vec<String>) {
    let prose_md = heading::format(para).unwrap_or_else(|| format_prose_range(para, 0));
    if !prose_md.is_empty() {
        md_blocks.push(prose_md);
    }
}

fn paragraph_has_sent_file_markers(para: &RawParagraph, max_embeds: usize) -> bool {
    if max_embeds == 0 || !para.text.contains('[') || !para.text.contains('(') {
        return false;
    }
    let mut line_start = 0usize;
    for raw_line in para.text.split('\n').take(DocumentLimits::MAX_NODES_PER_CONTAINER) {
        let line_end = line_start + raw_line.len();
        if embeds::split_agent_sent_file_line(para, line_start, line_end, max_embeds)
            .iter()
            .any(|span| matches!(span, SentFileSpan::Embed { .. }))
        {
            return true;
        }
        line_start = line_end + 1;
    }
    false
}

fn append_prose_with_sent_file_markers(para: &RawParagraph, nodes: &mut Vec<Node>, budget: &mut SentFileBudget<'_>) {
    let mut classified = Vec::new();
    let mut line_start = 0usize;
    for raw_line in para.text.split('\n').take(DocumentLimits::MAX_NODES_PER_CONTAINER) {
        let line_end = line_start + raw_line.len();
        classified.push(classify_line(para, raw_line, line_start, line_end));
        line_start = line_end + 1;
    }

    let mut sections: Vec<String> = Vec::new();
    let mut idx = 0usize;
    while idx < classified.len() {
        match &classified[idx] {
            ClassifiedLine::Plain { .. } => {
                let mut runs: Vec<Inline> = Vec::new();
                while idx < classified.len() {
                    let ClassifiedLine::Plain { start, end } = classified[idx] else {
                        break;
                    };
                    append_plain_line_with_sent_file_markers(para, start, end, &mut runs, &mut sections, nodes, budget);
                    idx += 1;
                }
                if !runs.is_empty() {
                    push_plain_runs_with_markdown_images(para, &runs, &mut sections);
                }
                flush_md_blocks_bounded(&mut sections, nodes, budget.block, budget.doc);
            }
            ClassifiedLine::ListItem { .. } => {
                let start = idx;
                while idx < classified.len() && matches!(classified[idx], ClassifiedLine::ListItem { .. }) {
                    idx += 1;
                }
                let list_md = list_markdown(para, &mut classified[start..idx]);
                if !list_md.is_empty() {
                    sections.push(list_md);
                    flush_md_blocks_bounded(&mut sections, nodes, budget.block, budget.doc);
                }
            }
        }
    }
}

fn append_plain_line_with_sent_file_markers(
    para: &RawParagraph,
    start: usize,
    end: usize,
    runs: &mut Vec<Inline>,
    sections: &mut Vec<String>,
    nodes: &mut Vec<Node>,
    budget: &mut SentFileBudget<'_>,
) {
    debug_assert!(!embeds::is_list_item_line(&para.text[start..end]));
    let spans = embeds::split_agent_sent_file_line(para, start, end, *budget.block);
    let has_embed = spans.iter().any(|span| matches!(span, SentFileSpan::Embed { .. }));
    if !has_embed {
        push_paragraph_runs(para, start, end, runs);
        return;
    }

    for span in spans {
        match span {
            SentFileSpan::Prose(range) => {
                push_paragraph_runs(para, range.start, range.end, runs);
            }
            SentFileSpan::Embed { range, embed } => {
                if !runs.is_empty() {
                    push_plain_runs_with_markdown_images(para, runs, sections);
                    runs.clear();
                }
                flush_md_blocks_bounded(sections, nodes, budget.block, budget.doc);
                if *budget.block > 0 && *budget.doc > 0 && nodes.len() < DocumentLimits::MAX_NODES_PER_CONTAINER {
                    *budget.block -= 1;
                    *budget.doc -= 1;
                    budget.sent_files.push(embed.asset.clone());
                    nodes.push(Node::Embed(embed));
                } else {
                    push_paragraph_runs(para, range.start, end, runs);
                    break;
                }
            }
        }
    }
}

fn push_paragraph_runs(para: &RawParagraph, start: usize, end: usize, runs: &mut Vec<Inline>) {
    if start >= end || end > para.text.len() || !para.text.is_char_boundary(start) || !para.text.is_char_boundary(end) {
        return;
    }
    if !runs.is_empty() {
        runs.push(Inline {
            text: String::from("\n"),
            style: InlineStyle::NONE,
            link: None,
        });
    }
    runs.extend(convert_runs(para.runs_in(start, end, false)));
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
        classified.push(classify_line(para, raw_line, line_start, line_end));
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
                push_plain_runs_with_markdown_images(para, &runs, &mut sections);
            }
            ClassifiedLine::ListItem { .. } => {
                let start = idx;
                while idx < classified.len() && matches!(classified[idx], ClassifiedLine::ListItem { .. }) {
                    idx += 1;
                }
                let list_md = list_markdown(para, &mut classified[start..idx]);
                if !list_md.is_empty() {
                    sections.push(list_md);
                }
            }
        }
    }

    sections.join("\n\n")
}

/// Convert observed marker columns to consecutive levels. A partial dedent
/// returns to the nearest shallower column. Repeating that position stays at
/// the same level. At the depth bound keep further items as siblings.
fn list_markdown(para: &RawParagraph, lines: &mut [ClassifiedLine]) -> String {
    let mut columns = [0; DocumentLimits::MAX_NESTING_DEPTH];
    let mut level = 0;
    let mut previous = None;
    for line in &mut *lines {
        let ClassifiedLine::ListItem { indent, .. } = line else {
            continue;
        };
        let column = *indent;
        if previous.is_none() || column < columns[0] {
            level = 0;
            columns[0] = column;
        } else if previous.is_some_and(|last| column >= last + 2) && level + 1 < columns.len() {
            level += 1;
            columns[level] = column;
        } else {
            while level > 0 && column < columns[level] {
                level -= 1;
            }
        }
        *indent = level;
        previous = Some(column);
    }
    format_list_slice(para, lines)
}

fn format_list_slice(para: &RawParagraph, lines: &[ClassifiedLine]) -> String {
    let mut groups: Vec<String> = Vec::new();
    let mut idx = 0usize;

    while idx < lines.len() {
        let ClassifiedLine::ListItem {
            indent: level,
            kind: group_kind,
            ..
        } = lines[idx]
        else {
            idx += 1;
            continue;
        };

        let mut bullet_items: Vec<String> = Vec::new();
        let mut ordered_items: Vec<String> = Vec::new();
        let mut boundary_numbers = Vec::new();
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
            if indent != level || !same_list_family(group_kind, kind) {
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
                if next_indent > level {
                    idx += 1;
                } else {
                    break;
                }
            }

            if child_start < idx {
                let child_md = format_list_slice(para, &lines[child_start..idx]);
                if !child_md.is_empty() {
                    if !item_md.is_empty() {
                        item_md.push_str("\n\n");
                    }
                    item_md.push_str(&child_md);
                }
            }

            match kind {
                ListKind::Bullet => bullet_items.push(item_md),
                ListKind::Ordered(number) => {
                    // Collapsed items can start separate numbered lists at one level.
                    if level + 1 == DocumentLimits::MAX_NESTING_DEPTH {
                        boundary_numbers.push(number);
                    }
                    ordered_items.push(item_md);
                }
                ListKind::Task => task_items.push((checked.unwrap_or(false), item_md)),
            }
        }

        let group_md = match group_kind {
            ListKind::Bullet => write::bullet_list(&bullet_items),
            ListKind::Ordered(_) if !boundary_numbers.is_empty() => write::numbered_items(
                boundary_numbers
                    .into_iter()
                    .zip(ordered_items.iter().map(String::as_str)),
            ),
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

fn classify_line(para: &RawParagraph, raw_line: &str, line_start: usize, line_end: usize) -> ClassifiedLine {
    let padding = raw_line.bytes().take_while(|&b| b == b' ').count();
    let trimmed = &raw_line[padding..];
    let observed = para.list_indent(line_start);
    let indent = padding + observed;
    let after_marker = ["- ", "• ", "◦ "]
        .into_iter()
        .find_map(|prefix| trimmed.strip_prefix(prefix))
        .or_else(|| (observed > 0 && trimmed.starts_with(['☑', '☐'])).then_some(trimmed));
    if let Some(item) = after_marker {
        let task = strip_task_marker(item);
        return ClassifiedLine::ListItem {
            indent,
            kind: if task.is_some() {
                ListKind::Task
            } else {
                ListKind::Bullet
            },
            checked: task.map(|(checked, _)| checked),
            body_start: line_end - item.len() + task.map_or(0, |(_, width)| width),
            body_end: line_end,
        };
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
            body_start: line_start + padding + digits_len + 2,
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

fn append_stripped_code_with_tokens(out: &mut String, out_tokens: &mut Vec<CodeToken>, para: &RawParagraph) {
    let base_out = out.len();
    let mut removed_marks: Vec<usize> = Vec::new();
    let mut raw_offset = 0usize;
    for (idx, line) in para.text.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
            raw_offset += 1;
        }
        if let Some(pos) = line.find(CODE_MARK) {
            removed_marks.push(raw_offset + pos);
            out.push_str(&line[..pos]);
            out.push_str(&line[pos + CODE_MARK.len_utf8()..]);
        } else {
            out.push_str(line);
        }
        raw_offset += line.len();
    }

    let mark_len = CODE_MARK.len_utf8();
    let map_offset = |raw: usize| -> usize {
        let mut shift = 0usize;
        for &mark_pos in &removed_marks {
            if raw >= mark_pos + mark_len {
                shift += mark_len;
            } else if raw > mark_pos {
                shift += raw - mark_pos;
            }
        }
        base_out + raw.saturating_sub(shift)
    };

    for tok in para.code_tokens() {
        if out_tokens.len() >= DocumentLimits::MAX_CODE_TOKENS {
            break;
        }
        let s = map_offset(tok.range.start as usize);
        let e = map_offset(tok.range.end as usize);
        if s < e
            && e <= out.len()
            && out.is_char_boundary(s)
            && out.is_char_boundary(e)
            && let (Ok(su), Ok(eu)) = (u32::try_from(s), u32::try_from(e))
            && out_tokens.last().is_none_or(|last| last.range.end <= su)
        {
            out_tokens.push(CodeToken {
                range: su..eu,
                class: tok.class,
            });
        }
    }
}

fn clamp_sgr_tokens(tokens: &[CodeToken], text: &str) -> Vec<CodeToken> {
    let mut out = Vec::with_capacity(tokens.len().min(DocumentLimits::MAX_CODE_TOKENS));
    for tok in tokens.iter().take(DocumentLimits::MAX_CODE_TOKENS) {
        let s = tok.range.start as usize;
        let e = (tok.range.end as usize).min(text.len());
        if s < e
            && text.is_char_boundary(s)
            && text.is_char_boundary(e)
            && let (Ok(su), Ok(eu)) = (u32::try_from(s), u32::try_from(e))
        {
            out.push(CodeToken {
                range: su..eu,
                class: tok.class,
            });
        }
    }
    out
}

/// Extract an explicit fence language only when the code block begins with a
/// Markdown fence delimiter line (` ```lang ` or ` ~~~lang `). Never guesses a
/// language from code content.
fn extract_explicit_fence(code: &str) -> (Option<&str>, &str) {
    let (first_line, rest_opt) = match code.split_once('\n') {
        Some((first, rest)) => (first, Some(rest)),
        None => (code, None),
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
    let Some(rest) = rest_opt else {
        return (language, "");
    };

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

/// Split plain non-code agent runs around local Markdown images (`![alt](dest)`)
/// whose destinations pass [`embeds::is_valid_embed_path_syntax`] and
/// [`embeds::embed_from_markdown_image`].
///
/// Rejects `asset:` and every URL scheme (`http://`, `https://`, `file://`,
/// `data:`, etc.) as well as inline code or linked runs, leaving them escaped
/// as ordinary text.
fn push_plain_runs_with_markdown_images(para: &RawParagraph, runs: &[Inline], sections: &mut Vec<String>) {
    let mut pending: Vec<Inline> = Vec::new();
    // Only use marker offsets if converting the runs kept the original text.
    let wrapped = para.has_wrapped_parts();
    let exact = !wrapped || runs.iter().flat_map(|run| run.text.bytes()).eq(para.text.bytes());
    let mut offset = 0;
    for run in runs {
        let start = offset;
        offset += run.text.len();
        if !exact || run.style.is_code() || run.link.is_some() || !run.text.contains("![") {
            pending.push(run.clone());
            continue;
        }

        let text = run.text.as_str();
        let masked = wrapped.then(|| para.marker_text(start..offset));
        let source = masked.as_deref().unwrap_or(text);
        let mut cursor = 0usize;
        while let Some(rel_start) = source[cursor..].find("![") {
            let start = cursor + rel_start;
            if let Some((end, image_md)) = parse_local_markdown_image_at(source, start) {
                if start > cursor {
                    pending.push(Inline {
                        text: text[cursor..start].to_owned(),
                        style: run.style,
                        link: None,
                    });
                }
                flush_pending_paragraph(&mut pending, sections);
                sections.push(image_md);
                cursor = end;
            } else {
                let next_pos = start + 2;
                pending.push(Inline {
                    text: text[cursor..next_pos].to_owned(),
                    style: run.style,
                    link: None,
                });
                cursor = next_pos;
            }
        }
        if cursor < text.len() {
            pending.push(Inline {
                text: text[cursor..].to_owned(),
                style: run.style,
                link: None,
            });
        }
    }

    flush_pending_paragraph(&mut pending, sections);
}

fn flush_pending_paragraph(pending: &mut Vec<Inline>, sections: &mut Vec<String>) {
    if pending.is_empty() {
        return;
    }
    let md = write::paragraph(pending);
    if !md.is_empty() {
        sections.push(md);
    }
    pending.clear();
}

fn parse_local_markdown_image_at(text: &str, start: usize) -> Option<(usize, String)> {
    let after_bang = text.get(start..)?.strip_prefix("![")?;
    let (alt, after_open_paren) = after_bang.split_once("](")?;
    if alt.contains(['[', ']', '\n', '\r', '\0']) {
        return None;
    }
    let (dest_raw, after_close_paren) = after_open_paren.split_once(')')?;
    if dest_raw.contains(['\n', '\r']) {
        return None;
    }
    let dest = dest_raw
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(dest_raw)
        .trim();
    if dest.is_empty() || dest.contains(['<', '>']) || !embeds::is_valid_embed_path_syntax(dest) {
        return None;
    }

    embeds::embed_from_markdown_image(dest, alt)?;
    let mut out = String::from("![");
    for ch in alt.chars() {
        if matches!(ch, '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push_str("](<");
    out.push_str(dest);
    out.push_str(">)");
    let end = text.len() - after_close_paren.len();
    Some((end, out))
}
