//! Full-history backward-paged builder using stability-verified turn-boundary
//! joins and bounded cross-edge reparses.

use std::collections::VecDeque;

use crate::model::{AgentKind, BlockBody, ConversationDocument};
use crate::reader::{ReaderLimits, ReaderStability, TerminalLines};

use super::stability::{check_page_join_with_stability, merge_stability_prepend};
use super::{
    HistoryPage, MAX_HISTORY_PAGE_LINES, PagedDocument, first_turn_boundary_line, parse_older_history_page,
    parse_tail_history_page,
};

/// Parse an entire terminal history into a [`PagedDocument`] by slicing from
/// the tail backward in pages of `page_lines` logical lines, aligning each seam
/// on a `BlockBody::Person` boundary, verifying every seam with
/// [`ReaderStability`], and reparsing across any unsafe seam up to
/// [`ReaderLimits::MAX_PARSED_LINES`].
#[must_use]
pub fn build_paged_document(kind: AgentKind, full_history: &TerminalLines, page_lines: usize) -> PagedDocument {
    let total = full_history.lines.len();
    if total == 0 {
        return PagedDocument::from_tail(parse_tail_history_page(kind, full_history));
    }

    let page_step = page_lines.clamp(1, MAX_HISTORY_PAGE_LINES);
    let (tail_page, tail_slice_start, tail_join_rel) = build_initial_tail(kind, full_history, page_step);
    let mut cross_edge_reparses = 0usize;

    if tail_slice_start == 0 || tail_join_rel == 0 {
        return PagedDocument::from_tail(tail_page);
    }

    let mut stack: VecDeque<WorkingPage> = VecDeque::new();
    push_tail_working_page(&mut stack, tail_page, tail_slice_start, total);

    let mut end_rel = tail_join_rel;
    while end_rel > 0 {
        let Some(front_ref) = stack.front() else {
            break;
        };
        if front_ref.has_clear_divider || front_ref.slice_start_rel == 0 {
            break;
        }

        // Cover at least one new line strictly before `front_ref.slice_start_rel`
        // so `slice_start_rel` decreases strictly on every iteration.
        let min_span = end_rel
            .saturating_sub(front_ref.slice_start_rel)
            .saturating_add(page_step)
            .min(MAX_HISTORY_PAGE_LINES)
            .min(end_rel);
        let (mut older, start_rel, hit_turn_bound) =
            parse_older_span_with_expansion(kind, full_history, end_rel, min_span, page_step);
        let join_line = full_history.base_line.saturating_add(end_rel as u64);

        let join_ok = check_page_join_with_stability(
            &older,
            &front_ref.cumulative_stability,
            front_ref.page.is_tail(),
            front_ref.has_clear_divider,
            front_ref.cumulative_embeds,
            front_ref.page.has_person_at(join_line),
            join_line,
        )
        .is_ok();

        if join_ok {
            let next_end_rel = commit_older_page(
                &mut stack,
                older,
                full_history.base_line,
                start_rel,
                end_rel,
                hit_turn_bound,
            );
            if next_end_rel >= end_rel {
                break;
            }
            end_rel = next_end_rel;
            continue;
        }

        let limit = page_merge_limit(front_ref.page.is_tail());
        if front_ref.slice_end_rel.saturating_sub(start_rel) <= limit {
            cross_edge_reparses = cross_edge_reparses.saturating_add(1);
            end_rel = merge_across_unsafe_seam(
                kind,
                full_history,
                &mut stack,
                start_rel,
                page_step,
                &mut cross_edge_reparses,
            );
        } else {
            // Hard trust-boundary limit: cannot grow one reader pass beyond
            // ReaderLimits::MAX_PARSED_LINES.
            older.truncated_turn = true;
            let next_end_rel = commit_older_page(&mut stack, older, full_history.base_line, start_rel, end_rel, true);
            if next_end_rel >= end_rel {
                break;
            }
            end_rel = next_end_rel;
        }
    }

    assemble_paged_document(stack, cross_edge_reparses)
}

/// Parse an entire terminal history into a joined [`ConversationDocument`]
/// using [`build_paged_document`].
#[must_use]
pub fn build_paged_history(kind: AgentKind, full_history: &TerminalLines, page_lines: usize) -> ConversationDocument {
    build_paged_document(kind, full_history, page_lines).to_document()
}

struct WorkingPage {
    page: HistoryPage,
    slice_start_rel: usize,
    slice_end_rel: usize,
    cumulative_stability: ReaderStability,
    cumulative_embeds: usize,
    has_clear_divider: bool,
}

const fn page_merge_limit(is_tail: bool) -> usize {
    if is_tail {
        ReaderLimits::MAX_PARSED_LINES
    } else {
        MAX_HISTORY_PAGE_LINES
    }
}

fn push_tail_working_page(
    stack: &mut VecDeque<WorkingPage>,
    tail_page: HistoryPage,
    slice_start_rel: usize,
    total: usize,
) {
    let stability = tail_page.stability.clone();
    let embeds = tail_page.embed_count;
    let clear = tail_page.has_clear_divider();
    stack.push_front(WorkingPage {
        page: tail_page,
        slice_start_rel,
        slice_end_rel: total,
        cumulative_stability: stability,
        cumulative_embeds: embeds,
        has_clear_divider: clear,
    });
}

fn next_expanded_span(cur_span: usize, page_step: usize, cap: usize) -> usize {
    cur_span
        .saturating_mul(2)
        .max(cur_span.saturating_add(page_step))
        .min(cap)
}

fn build_initial_tail(kind: AgentKind, full_history: &TerminalLines, page_step: usize) -> (HistoryPage, usize, usize) {
    let total = full_history.lines.len();
    expand_tail_from(
        kind,
        full_history,
        total.saturating_sub(page_step.min(total)),
        page_step,
        None,
    )
}

fn expand_tail_from(
    kind: AgentKind,
    full_history: &TerminalLines,
    mut tail_start: usize,
    page_step: usize,
    mut reparses: Option<&mut usize>,
) -> (HistoryPage, usize, usize) {
    let total = full_history.lines.len();
    loop {
        let tail_input = slice_terminal_lines(full_history, tail_start, total);
        let mut tail_page = parse_tail_history_page(kind, &tail_input);
        if tail_start == 0 {
            return (tail_page, 0, 0);
        }
        if let Some(join_rel) = find_safe_tail_join_rel(&tail_page, full_history.base_line, tail_start, total) {
            return (tail_page, tail_start, join_rel);
        }
        let cur_span = total.saturating_sub(tail_start);
        if cur_span >= ReaderLimits::MAX_PARSED_LINES {
            if tail_page.has_clear_divider() {
                return (tail_page, tail_start, 0);
            }
            let fallback_rel = first_turn_boundary_line(&tail_page.doc)
                .and_then(|line| line.checked_sub(full_history.base_line))
                .and_then(|rel| usize::try_from(rel).ok())
                .filter(|&rel| rel > 0 && rel < total)
                .unwrap_or_else(|| {
                    tail_page.truncated_turn = true;
                    tail_start
                });
            return (tail_page, tail_start, fallback_rel);
        }
        let next_span = next_expanded_span(cur_span, page_step, ReaderLimits::MAX_PARSED_LINES.min(total));
        tail_start = total.saturating_sub(next_span);
        if let Some(count) = reparses.as_deref_mut() {
            *count = count.saturating_add(1);
        }
    }
}

fn find_safe_tail_join_rel(tail_page: &HistoryPage, base_line: u64, tail_start: usize, total: usize) -> Option<usize> {
    if tail_page.has_clear_divider()
        || tail_page.stability.invalidates_prefix
        || tail_page.stability.sidebar_col.is_some()
        || tail_page.stability.layout.has_table_at_start
    {
        return None;
    }
    let stable_before = tail_page.stability.stable_before_line()?;
    for block in &tail_page.doc.blocks {
        if !matches!(block.body, BlockBody::Person(_)) {
            continue;
        }
        let abs_line = block.id.line();
        if abs_line >= stable_before {
            break;
        }
        let Some(rel) = abs_line.checked_sub(base_line).and_then(|d| usize::try_from(d).ok()) else {
            continue;
        };
        if rel == 0 || rel < tail_start || rel >= total {
            continue;
        }
        let has_seam = tail_page
            .stability
            .turn_keys
            .iter()
            .any(|key| key.start_line == abs_line && key.had_redraw_seam_before);
        if !has_seam {
            return Some(rel);
        }
    }
    None
}

fn parse_older_span_with_expansion(
    kind: AgentKind,
    full_history: &TerminalLines,
    end_rel: usize,
    initial_span: usize,
    page_step: usize,
) -> (HistoryPage, usize, bool) {
    let sentinel = full_history.lines.get(end_rel);
    let join_line = full_history.base_line.saturating_add(end_rel as u64);
    let cap = MAX_HISTORY_PAGE_LINES.min(end_rel);
    let mut span = initial_span.clamp(1, cap);
    loop {
        let start_rel = end_rel.saturating_sub(span);
        let slice = slice_terminal_lines(full_history, start_rel, end_rel);
        let parsed = parse_older_history_page(kind, &slice, sentinel, join_line);
        let has_person = parsed.first_turn_boundary_line().is_some();
        let has_clear = parsed.has_clear_divider();
        if start_rel == 0 || has_person || has_clear || span >= cap {
            let hit_bound = start_rel > 0 && !has_person && !has_clear && span >= MAX_HISTORY_PAGE_LINES;
            return (parsed, start_rel, hit_bound);
        }
        span = next_expanded_span(span, page_step, cap);
    }
}

fn commit_older_page(
    stack: &mut VecDeque<WorkingPage>,
    mut older: HistoryPage,
    base_line: u64,
    start_rel: usize,
    end_rel: usize,
    hit_turn_bound: bool,
) -> usize {
    let join_line = base_line.saturating_add(end_rel as u64);
    let next_end_rel = if start_rel == 0 || older.has_clear_divider() {
        0
    } else if let Some(person_line) = older.first_turn_boundary_line()
        && let Some(p_rel) = person_line.checked_sub(base_line).and_then(|d| usize::try_from(d).ok())
        && p_rel >= start_rel
        && p_rel < end_rel
    {
        if p_rel > start_rel {
            older.trim_blocks_before(person_line);
        }
        p_rel
    } else {
        if hit_turn_bound {
            older.truncated_turn = true;
        }
        start_rel
    };

    if let Some(front) = stack.front_mut() {
        front.page.trim_blocks_before(join_line);
    }

    let (cumulative_stability, cumulative_embeds, has_clear) = match stack.front() {
        Some(front) => (
            merge_stability_prepend(&older.stability, join_line, &front.cumulative_stability),
            older.embed_count.saturating_add(front.cumulative_embeds),
            older.has_clear_divider() || front.has_clear_divider,
        ),
        None => (older.stability.clone(), older.embed_count, older.has_clear_divider()),
    };

    stack.push_front(WorkingPage {
        page: older,
        slice_start_rel: start_rel,
        slice_end_rel: end_rel,
        cumulative_stability,
        cumulative_embeds,
        has_clear_divider: has_clear,
    });
    next_end_rel
}

fn merge_across_unsafe_seam(
    kind: AgentKind,
    full_history: &TerminalLines,
    stack: &mut VecDeque<WorkingPage>,
    start_rel: usize,
    page_step: usize,
    cross_edge_reparses: &mut usize,
) -> usize {
    let total = full_history.lines.len();
    let Some(popped) = stack.pop_front() else {
        return 0;
    };

    if popped.page.is_tail() {
        let initial_start = start_rel.min(popped.slice_start_rel);
        let (tail_page, tail_start, join_rel) =
            expand_tail_from(kind, full_history, initial_start, page_step, Some(cross_edge_reparses));
        push_tail_working_page(stack, tail_page, tail_start, total);
        return join_rel;
    }

    let combined_end_rel = popped.slice_end_rel;
    let sentinel = full_history.lines.get(combined_end_rel);
    let join_line = full_history.base_line.saturating_add(combined_end_rel as u64);
    let slice = slice_terminal_lines(full_history, start_rel, combined_end_rel);
    let mut combined = parse_older_history_page(kind, &slice, sentinel, join_line);

    let can_attach = stack.front().is_none_or(|next_front| {
        check_page_join_with_stability(
            &combined,
            &next_front.cumulative_stability,
            next_front.page.is_tail(),
            next_front.has_clear_divider,
            next_front.cumulative_embeds,
            next_front.page.has_person_at(join_line),
            join_line,
        )
        .is_ok()
    });

    if can_attach {
        let hit_bound = start_rel > 0
            && !combined.has_clear_divider()
            && combined.first_turn_boundary_line().is_none()
            && combined_end_rel.saturating_sub(start_rel) >= MAX_HISTORY_PAGE_LINES;
        return commit_older_page(
            stack,
            combined,
            full_history.base_line,
            start_rel,
            combined_end_rel,
            hit_bound,
        );
    }

    if let Some(next_front) = stack.front()
        && next_front.slice_end_rel.saturating_sub(start_rel) <= page_merge_limit(next_front.page.is_tail())
    {
        *cross_edge_reparses = cross_edge_reparses.saturating_add(1);
        return merge_across_unsafe_seam(kind, full_history, stack, start_rel, page_step, cross_edge_reparses);
    }

    combined.truncated_turn = true;
    commit_older_page(
        stack,
        combined,
        full_history.base_line,
        start_rel,
        combined_end_rel,
        true,
    )
}

fn assemble_paged_document(mut stack: VecDeque<WorkingPage>, cross_edge_reparses: usize) -> PagedDocument {
    let tail = stack.pop_back().map(|wp| wp.page);
    let mut older_pages = VecDeque::with_capacity(stack.len());
    let mut total_blocks = tail.as_ref().map_or(0, |t| t.blocks().len());
    for wp in stack {
        total_blocks = total_blocks.saturating_add(wp.page.blocks().len());
        older_pages.push_back(wp.page);
    }
    let revision = tail.as_ref().map_or(1, |t| t.doc.revision.max(1));
    PagedDocument::from_assembled(older_pages, tail, revision, total_blocks, cross_edge_reparses)
}

fn slice_terminal_lines(full_history: &TerminalLines, start_rel: usize, end_rel: usize) -> TerminalLines {
    let clamped_start = start_rel.min(full_history.lines.len());
    let clamped_end = end_rel.min(full_history.lines.len()).max(clamped_start);
    let mut lines = full_history.lines[clamped_start..clamped_end].to_vec();
    if clamped_start > 0
        && let Some(first) = lines.first_mut()
    {
        first.mark_preceded();
    }
    TerminalLines {
        base_line: full_history.base_line.saturating_add(clamped_start as u64),
        lines,
    }
}
