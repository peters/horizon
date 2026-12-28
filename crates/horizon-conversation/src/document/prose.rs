//! Conversion of person and agent [`RawParagraph`] sequences into Horizon
//! Markdown and bounded [`Node`]s.

mod heading;
mod next_number;
mod prompt_links;
mod reply_links;

use std::collections::HashSet;
use std::iter::Peekable;
use std::ops::Range;

use crate::embeds::{self, SentFileSpan};
use crate::markdown::{self, write};
use crate::model::{AgentKind, AssetRef, CodeToken, DocumentLimits, Inline, InlineStyle, Node};
use crate::reader::layout::{CODE_MARK, QUOTE_BAR};
use crate::reader::{RawParagraph, ReaderLimits};
use crate::show;

use self::next_number::ListNumbers;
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
    let mut parsed = markdown::parse::reply_nodes(&md, remaining);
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
    heading::separate_opening_row(&paragraphs[0], &mut nodes);
    show::split_adjacent_lines(&mut nodes);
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
    let mut rows = prose_rows(para, 0).peekable();
    let mut sections = Vec::new();
    while let Some(line) = rows.peek() {
        match line {
            ClassifiedLine::Plain { .. } => {
                let mut runs = PlainRuns::default();
                while let Some(&ClassifiedLine::Plain { start, end }) = rows.peek() {
                    rows.next();
                    append_plain_line_with_sent_file_markers(para, start, end, &mut runs, &mut sections, nodes, budget);
                }
                push_plain_runs_with_markdown_images(para, &mut runs, &mut sections);
            }
            ClassifiedLine::ListItem { .. } => sections.push(format_list_level(para, &mut rows, 0)),
        }
        flush_md_blocks_bounded(&mut sections, nodes, budget.block, budget.doc);
    }
}

fn append_plain_line_with_sent_file_markers(
    para: &RawParagraph,
    start: usize,
    end: usize,
    runs: &mut PlainRuns,
    sections: &mut Vec<String>,
    nodes: &mut Vec<Node>,
    budget: &mut SentFileBudget<'_>,
) {
    debug_assert!(!embeds::is_list_item_line(&para.text[start..end]));
    let spans = embeds::split_agent_sent_file_line(para, start, end, *budget.block);
    let has_embed = spans.iter().any(|span| matches!(span, SentFileSpan::Embed { .. }));
    if !has_embed {
        if start < end {
            runs.append(para, start, end);
        }
        return;
    }

    for span in spans {
        match span {
            SentFileSpan::Prose(range) => {
                runs.append(para, range.start, range.end);
            }
            SentFileSpan::Embed { range, embed } => {
                push_plain_runs_with_markdown_images(para, runs, sections);
                flush_md_blocks_bounded(sections, nodes, budget.block, budget.doc);
                if *budget.block > 0 && *budget.doc > 0 && nodes.len() < DocumentLimits::MAX_NODES_PER_CONTAINER {
                    *budget.block -= 1;
                    *budget.doc -= 1;
                    budget.sent_files.push(embed.asset.clone());
                    nodes.push(Node::Embed(embed));
                } else {
                    runs.append(para, range.start, end);
                    break;
                }
            }
        }
    }
}

/// Adjacent prose can start after a quote bar, a list or a sent file.
#[derive(Default)]
struct PlainRuns {
    start: Option<usize>,
    inlines: Vec<Inline>,
}

impl PlainRuns {
    fn append(&mut self, para: &RawParagraph, start: usize, end: usize) {
        if self.start.is_some() {
            self.inlines.push(Inline {
                text: String::from("\n"),
                style: InlineStyle::NONE,
                link: None,
            });
        } else {
            self.start = Some(start);
        }
        self.inlines.extend(convert_runs(para.runs_in(start, end, false)));
    }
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
    Literal,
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

// Stream the items instead of cutting the list at the paragraph row limit.
// Only list rows may continue past it. No extra row can grant file access.
fn prose_rows(para: &RawParagraph, mut start: usize) -> impl Iterator<Item = ClassifiedLine> + '_ {
    let body = para.text.get(start..).unwrap_or_default();
    let mut columns = [0; DocumentLimits::MAX_NESTING_DEPTH];
    let mut level = 0;
    let mut previous = None;
    let mut numbers = ListNumbers::default();
    body.split('\n')
        .take(ReaderLimits::MAX_PARSED_LINES)
        .enumerate()
        .map_while(move |(index, line)| {
            let end = start + line.len();
            let mut row = classify_line(para, line, start, end);
            if previous.is_some() && end == para.text.len() && matches!(row, ClassifiedLine::Plain { .. }) {
                let text = line.trim_start_matches(' ');
                let column = line.len() - text.len() + para.list_indent(start);
                if let Some(item) = numbers.starts_next(text, column, &columns[..=level], end) {
                    row = item;
                }
            }
            start = end + 1;
            if index >= DocumentLimits::MAX_NODES_PER_CONTAINER
                && (previous.is_none() || !matches!(row, ClassifiedLine::ListItem { .. }))
            {
                return None;
            }
            if let ClassifiedLine::ListItem { indent, kind, .. } = &mut row {
                // A partial dedent returns to the nearest shallower column.
                // Keep this stack across sibling lists at the item limit.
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
                numbers.note(level, *kind);
                previous = Some(column);
            } else {
                previous = None;
            }
            Some(row)
        })
}

fn format_prose_range(para: &RawParagraph, body_start: usize) -> String {
    let mut rows = prose_rows(para, body_start).peekable();
    let mut sections = Vec::new();
    while let Some(line) = rows.peek() {
        match line {
            ClassifiedLine::Plain { .. } => {
                let mut runs = PlainRuns::default();
                while let Some(&ClassifiedLine::Plain { start, end }) = rows.peek() {
                    rows.next();
                    runs.append(para, start, end);
                }
                push_plain_runs_with_markdown_images(para, &mut runs, &mut sections);
            }
            ClassifiedLine::ListItem { .. } => sections.push(format_list_level(para, &mut rows, 0)),
        }
    }

    sections.join("\n\n")
}

fn format_list_level(
    para: &RawParagraph,
    lines: &mut Peekable<impl Iterator<Item = ClassifiedLine>>,
    level: usize,
) -> String {
    let mut groups = String::new();
    while let Some(&ClassifiedLine::ListItem {
        indent,
        kind: group_kind,
        ..
    }) = lines.peek()
    {
        if indent != level {
            break;
        }
        let mut plain_items = Vec::new();
        let mut ordered_items = Vec::new();
        let mut task_items = Vec::new();

        for _ in 0..DocumentLimits::MAX_NODES_PER_CONTAINER {
            let Some(&ClassifiedLine::ListItem {
                indent,
                kind,
                checked,
                body_start,
                body_end,
            }) = lines.peek()
            else {
                break;
            };
            if indent != level || !same_list_family(group_kind, kind) {
                break;
            }
            lines.next();
            let runs = convert_runs(para.runs_in(body_start, body_end, false));
            let mut item_md = write::paragraph(&runs);
            if matches!(lines.peek(), Some(ClassifiedLine::ListItem { indent, .. }) if *indent > level) {
                let child_md = format_list_level(para, lines, level + 1);
                if !child_md.is_empty() {
                    if !item_md.is_empty() {
                        item_md.push_str("\n\n");
                    }
                    item_md.push_str(&child_md);
                }
            }

            match kind {
                ListKind::Bullet | ListKind::Literal => plain_items.push(item_md),
                ListKind::Ordered(number) => ordered_items.push((number, item_md)),
                ListKind::Task => task_items.push((checked.unwrap_or(false), item_md)),
            }
        }

        let group_md = match group_kind {
            ListKind::Bullet => write::bullet_list(&plain_items),
            ListKind::Literal => plain_items.join("\n\n"),
            ListKind::Ordered(_) => {
                write::numbered_items(ordered_items.iter().map(|(number, item)| (*number, item.as_str())))
            }
            ListKind::Task => write::task_list(&task_items),
        };
        if !groups.is_empty() && !group_md.is_empty() {
            groups.push_str("\n\n");
        }
        groups.push_str(&group_md);
    }

    groups
}

fn same_list_family(a: ListKind, b: ListKind) -> bool {
    matches!(
        (a, b),
        (ListKind::Bullet, ListKind::Bullet)
            | (ListKind::Task, ListKind::Task)
            | (ListKind::Literal, ListKind::Literal)
            | (ListKind::Ordered(_), ListKind::Ordered(_))
    )
}

fn classify_line(para: &RawParagraph, raw_line: &str, line_start: usize, line_end: usize) -> ClassifiedLine {
    let padding = raw_line.bytes().take_while(|&b| b == b' ').count();
    let trimmed = &raw_line[padding..];
    let observed = para.list_indent(line_start);
    let indent = padding + observed;
    // The programs draw the marker of the last item before its text.
    let is_last = line_end == para.text.len();
    let is_empty_item = is_last && matches!(trimmed, "-" | "•" | "◦");
    let after_marker = ["- ", "• ", "◦ "]
        .into_iter()
        .find_map(|prefix| trimmed.strip_prefix(prefix))
        .or_else(|| is_empty_item.then_some(""))
        .or_else(|| {
            let is_task =
                trimmed.starts_with(['☑', '☐']) && (observed > 0 || para.has_painted_task(line_start + padding));
            is_task.then_some(trimmed)
        })
        .or_else(|| (para.painted_tasks && painted_task(trimmed).is_some()).then_some(trimmed));
    if let Some(item) = after_marker {
        let task = strip_task_marker(item).or_else(|| painted_task(item).filter(|_| para.painted_tasks));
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
    // A plain number with a full stop can be a reply. An item has a color.
    let is_empty_number =
        is_last && &trimmed[digits_len..] == "." && para.painted_head(line_start + padding) == Some(trimmed);
    if digits_len > 0
        && (is_empty_number || trimmed[digits_len..].starts_with(". "))
        && let Ok(number) = trimmed[..digits_len].parse::<u64>()
    {
        // CommonMark accepts up to nine digits. A numeric start loses any padding.
        // Keep these rows on the list path so they cannot introduce file actions.
        let (kind, marker_len) = if digits_len > 9 || (digits_len > 1 && trimmed.starts_with('0')) {
            (ListKind::Literal, 0)
        } else {
            (ListKind::Ordered(number), (digits_len + 2).min(trimmed.len()))
        };
        return ClassifiedLine::ListItem {
            indent,
            kind,
            checked: None,
            body_start: line_start + padding + marker_len,
            body_end: line_end,
        };
    }

    ClassifiedLine::Plain {
        start: line_start,
        end: line_end,
    }
}

/// Agy paints a task without a bullet, and with a check mark (CONV-179).
fn painted_task(text: &str) -> Option<(bool, usize)> {
    [("[✓] ", true), ("[ ] ", false)]
        .into_iter()
        .find(|(marker, _)| text.starts_with(marker))
        .map(|(marker, checked)| (checked, marker.len()))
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

/// Inline formatting can remove emphasis and code delimiters. A generated
/// link label or any other mismatch is not proof of an image's source.
fn source_run(text: &str, from: usize, run: &str) -> Option<Range<usize>> {
    let source = text.get(from..)?;
    let skip = source.find(run)?;
    if !source[..skip].trim_matches(['*', '`']).is_empty() {
        return None;
    }
    let start = from + skip;
    Some(start..start + run.len())
}

/// Split plain non-code agent runs around local Markdown images (`![alt](dest)`)
/// whose destinations pass [`embeds::is_valid_embed_path_syntax`] and
/// [`embeds::embed_from_markdown_image`].
///
/// Rejects `asset:` and every URL scheme (`http://`, `https://`, `file://`,
/// `data:`, etc.) as well as inline code or linked runs, leaving them escaped
/// as ordinary text.
fn push_plain_runs_with_markdown_images(para: &RawParagraph, runs: &mut PlainRuns, sections: &mut Vec<String>) {
    let mut pending = Vec::new();
    let wrapped = para.has_wrapped_parts();
    let mut offset = runs.start.take().filter(|_| wrapped);
    for run in runs.inlines.drain(..) {
        let text = run.text.as_str();
        let original = offset.and_then(|from| source_run(&para.text, from, text));
        offset = original.as_ref().map(|range| range.end);
        if (wrapped && original.is_none()) || run.style.is_code() || run.link.is_some() || !text.contains("![") {
            pending.push(run);
            continue;
        }

        let masked = original.map(|range| para.marker_text(range));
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
