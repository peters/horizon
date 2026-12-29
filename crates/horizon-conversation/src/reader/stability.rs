//! Reader-reported stability metadata for incremental document construction.
//!
//! Every reader pass computes a [`ReaderStability`] alongside its
//! [`super::RawDocument`]. The incremental builder relies solely on this
//! contract (with no per-rule special cases) to decide whether a reused prefix
//! is guaranteed to match a full-window build.
//!
//! ## Cross-line rules covered by `ReaderStability`
//!
//! | Rule / module | Look-back / scope | Stability enforcement |
//! |---|---|---|
//! | `claude::input_box_span` / `drop_input_box_end` | Up to `MAX_INPUT_BOX_SCAN_LINES` (64) lines above lower border plus trailing blank/border lines | `claude::build_stability` caps `stable_before_line` at `body_end - (MAX_INPUT_BOX_SCAN_LINES + 4)` |
//! | `claude::history::clear_mark` and `banners` (the mark of a clear, `/compact`, full and partial logo banner redraws, proved banner/local-command override of unclosed fences in prose) | Unbounded for a clear, `/compact`, mid-body full/partial banner redraw seams; up to `MAX_FENCED_BANNER_CLOSE_LOOKAHEAD` (24) lines for closing-fence lookahead | `invalidates_prefix` on dividers/redrawn banners; `open_fence_start`, `overridden_fence_start`, `trailing_banner_start`, and `pending_start_notice_start` clamp `stable_before_line` |
//! | `claude::history::notices` (proved and bounded generic start-screen notices up to 8 non-empty / 16 scanned lines, standalone start notices after long scrollback, `/compact` echoes) | Up to `MAX_GENERIC_BANNER_NOTICE_SCAN_LINES` (16) lines after a proved banner; trailing blank tail before next proved `❯` prompt for pending mid-body notices; up to 2 lines after `❯ /compact` | `invalidates_prefix` on standalone mid-body notices and fallback `/compact` divider; `trailing_banner_start`, `pending_start_notice_start`, and `pending_compact_echo_start` clamp `stable_before_line` |
//! | `claude::history::local_commands` (proved paired local command echo + result + wrapped indent `>= 5` continuations) | Look-ahead `row + 1` for result, unbounded wrapped continuations, and scan to next `❯`/`●`/`⏺`/`✻` for `is_inside_claude_agent_turn`; tool-call state at slice start | `pending_local_command_start` clamps `stable_before_line` until pairing, continuations, and turn-boundary status are decided; `starts_with_local_command_echo` sets `invalidates_prefix` |
//! | `claude::history::local_commands` (unpaired orphaned model/effort results and dismissed/cancelled hook remnants) | Forward scan past blank lines to next proved `❯` prompt; mid-body seam is unbounded across turns | `pending_orphan_result_start` clamps `stable_before_line` while only blank lines follow; `orphaned_local_command_results` sets `invalidates_prefix` |
//! | `claude::growing` (complete repaints of a growing reply) | Adjacent whole screens within the reader window | `invalidates_prefix` and `stable_before_line` clamped to the earliest superseded prompt |
//! | `claude::answered_form` (rows that an answered form left in the scrollback, and the rows above it that Claude Code drew again below it) | From `MAX_REPEATED_ROWS` rows above the solid rule of the form to the row that ends it, unbounded below within the reader window | `stable_before_line` clamped above the rows that can repeat, until the form has an end and `MAX_REPEATED_ROWS` rows below it |
//! | `claude::plan_file_line` (the path of the plan file above a question form) | The rule directly above the label and the muted rows directly below it | None: the rows above and the row itself decide, and the active block holds them all |
//! | `claude::history::thinking` (the full text of a thinking) | From the marker row to the next row outside the text column, unbounded within the reader window | None: the span is below the start of the active block, or a later row at column 0 ended it |
//! | `claude::history::dedup` (orphan tail collapse, single-turn and multi-turn replay dedup including resize seams and continuation-boundary `Agent` prefix match) | Unbounded across turns (6-turn status/orphan lookback, 2..=8 turn replay window, `had_redraw_seam_before`) | `turn_keys`, `pre_dedup_turn_keys` (`person_hash`, `status_hash`, `had_redraw_seam_before`) checked in `can_splice_tail` and `can_splice_head` |
//! | `claude::question` / `permission` trailing cards & Rewind overlay (`AgentOverlay`) | Bounded trailing card up to `TAIL_SCAN_LIMIT` (80) lines plus preceding blank/border lines; an open Claude Code form up to its opening rule, at most `FORM_SCAN_LIMIT` (2000) lines | Clamped via `question_start`, `perm_start`, and `permission_tail_lookback_start` |
//! | `line_format` (`Codex` / `Agy` / `Grok` tail, dismiss tips, menus) | 80 lines with a Codex question preview, 40 for other Codex tails, 26 otherwise + active block | `body_end - tail_margin`, `agy_trailing_rail_start`, `unstripped_menu_start`, `perm_start` |
//! | `line_format` Codex `■ ` notice (`parse_line_bullet`) | Single-line (0 cross-line look-back; checks `full_row_band_bg` on current line outside fences) | Fence state tracked by `has_open_fence` |
//! | `line_format::codex_rows` (Codex interruption, compaction and review boundary rows; startup tip below a banner) | Look-ahead of up to 3 rows for a wrapped interruption row and up to 16 rows for a wrapped review row; the tip pass reads from a banner header to the first blank row after the tip | Inside the 26-line `line_format` tail; fence state tracked by `has_open_fence` |
//! | `boxed` (`OpenCode` / `KiloCode` / `Pi` frames, sidebar crop, band color) | Up to 80 lines + whole-window sidebar/band | `body_end - 80`, `sidebar_col`, `pi_user_band_bg` |
//! | `layout` (`mark_layout`, `mark_code`, `tables`) | Whole-window ANSI colors, max width, soft-wrap threshold, open frames, trailing tables | `LayoutStability` (`has_ansi`, color locks, `max_line_width`, `min_soft_wrap_threshold`, `unstable_from_line`, `has_table_at_start`) |
//! | `input_field::extract_agent_input_field` & `model_info::extract_model_info` (banner or proved local-command pair only, anti-spoof gated) | Full trailing snapshot (not spliced incrementally) | Computed directly from the full `TerminalLines` snapshot on every worker revision |
//! | `interrupt::extract_interrupt_marker` | Full trailing snapshot (`drop_input_box_end`, fence state, up to 24 tool/declined context lines + 3 wrapped continuations; not spliced incrementally) | Computed directly from the full `TerminalLines` snapshot on every worker revision |

use crate::reader::TerminalColor;

/// Fingerprint of one Claude Code turn used to detect whether a newly parsed
/// tail could interact with earlier turns through redraw deduplication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnDedupKey {
    /// Absolute line number of the first block in this turn.
    pub start_line: u64,
    /// FNV-64 hash of the normalized person prompt text, if the turn starts
    /// with a `Person` block.
    pub person_hash: Option<u64>,
    /// FNV-64 hash of the turn's completion status line, if any.
    pub status_hash: Option<u64>,
    /// Whether a redraw seam (stripped model echo or collapsed orphan tail)
    /// occurred immediately before this turn.
    pub had_redraw_seam_before: bool,
}

/// Whole-window layout invariants collected during `mark_layout`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutStability {
    /// Whether any line in `0..body_end` carried ANSI styling.
    pub has_ansi: bool,
    /// Whether the ANSI layout pass observed any non-table answer lines.
    pub has_styled_answer_lines: bool,
    /// Provisional prose color used by `mark_code`.
    pub provisional_prose_color: Option<TerminalColor>,
    /// Whether `provisional_prose_color` is saturated (`DefaultForeground` or
    /// 40 voting lines) so later lines cannot change it.
    pub provisional_locked: bool,
    /// Whether every voting line in `provisional_prose_color` was
    /// `DefaultForeground` (or no voting lines existed).
    pub all_provisional_default_fg: bool,
    /// Final resolved prose color for non-quoted agent paragraphs.
    pub prose_color: Option<TerminalColor>,
    /// Whether `prose_color` is saturated (`DefaultForeground` on a long line
    /// or 40 long lines) so later lines cannot change it.
    pub prose_color_locked: bool,
    /// Whether every voting line in `prose_color` was `DefaultForeground`
    /// (no non-default long or short votes).
    pub all_prose_default_fg: bool,
    /// Maximum non-border line width in `0..body_end` (used by wrap and `mark_code`).
    pub max_line_width: usize,
    /// Earliest absolute line number achieving `max_line_width`, if any.
    pub earliest_max_line_width_line: Option<u64>,
    /// Latest absolute line number achieving `max_line_width`, if any.
    pub max_line_width_line: Option<u64>,
    /// Smallest `prev_len + 1 + first_word` that evaluated to `is_hard == false`
    /// in `mark_code`. A longer line `>= this` would flip that line to `true`.
    pub min_soft_wrap_threshold: Option<usize>,
    /// Earliest absolute line number of an unclosed frame or trailing table
    /// that could change when lines are appended after `body_end`.
    pub unstable_from_line: Option<u64>,
    /// Whether a normalized table reached index `0` of this slice (meaning it
    /// could have extended above the slice start in a full-window build).
    pub has_table_at_start: bool,
}

/// Stability contract reported by a reader for the [`super::RawDocument`] it
/// just produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReaderStability {
    /// Exclusive upper bound (absolute line number) of the prefix that cannot
    /// be altered by bounded look-back rules from any future tail appended at
    /// or after the end of the current window.
    ///
    /// `None` means no prefix of this document is safe to reuse.
    pub stable_before_line: Option<u64>,
    /// Whole-window layout invariants for `mark_layout`.
    pub layout: LayoutStability,
    /// Whether this slice (when parsed as a tail or head) contains an unbounded
    /// look-back trigger (such as a clear, `/compact`, a banner redraw, a
    /// redraw seam, or a sidebar crop) that invalidates splicing.
    pub invalidates_prefix: bool,
    /// Whether an unclosed code fence remained open at the end of this slice.
    pub has_open_fence: bool,
    /// Sidebar crop column detected for `OpenCode` / Kilo Code, if any.
    pub sidebar_col: Option<usize>,
    /// Pi user-message background band color detected from the first box, if any.
    pub pi_user_band_bg: Option<TerminalColor>,
    /// Post-dedup turn keys for the document (stored on the cached previous
    /// document and merged across incremental splices).
    pub turn_keys: Vec<TurnDedupKey>,
    /// Pre-dedup turn keys observed while parsing this slice (checked against
    /// earlier prefix turns when this slice is spliced as a tail).
    pub pre_dedup_turn_keys: Vec<TurnDedupKey>,
}

impl ReaderStability {
    /// Clamp [`Self::stable_before_line`] downward to at most `line`.
    pub fn clamp_stable_before(&mut self, line: u64) {
        self.stable_before_line = Some(self.stable_before_line.map_or(line, |cur| cur.min(line)));
    }

    /// Exclusive upper bound of the reusable prefix, if any.
    #[must_use]
    pub const fn stable_before_line(&self) -> Option<u64> {
        if self.sidebar_col.is_some() {
            return None;
        }
        self.stable_before_line
    }

    /// Return `true` when `head` (parsed from `[window_base ..= head_end_abs]`)
    /// can be spliced safely before the reused middle starting at `head_end_abs`.
    #[must_use]
    pub fn can_splice_head(&self, head_end_abs: u64, head: &Self) -> bool {
        if self.sidebar_col.is_some()
            || head.sidebar_col.is_some()
            || head.invalidates_prefix
            || head.has_open_fence
            || self.pi_user_band_bg != head.pi_user_band_bg
        {
            return false;
        }
        if !layout_compatible_for_slice(&self.layout, &head.layout, true) {
            return false;
        }
        // Check that no turn in `head` (excluding the trailing sentinel at
        // `head_end_abs`) could deduplicate with any turn in the middle.
        if !head.pre_dedup_turn_keys.is_empty() && !self.turn_keys.is_empty() {
            let middle_turns = self.turn_keys.iter().filter(|t| t.start_line >= head_end_abs);
            for ht in head.pre_dedup_turn_keys.iter().filter(|t| t.start_line < head_end_abs) {
                if let Some(ph) = ht.person_hash
                    && middle_turns.clone().any(|mt| mt.person_hash == Some(ph))
                {
                    return false;
                }
                if let Some(sh) = ht.status_hash
                    && middle_turns.clone().take(6).any(|mt| mt.status_hash == Some(sh))
                {
                    return false;
                }
            }
        }
        true
    }

    /// Return `true` when `tail` (parsed from `[splice_abs_line ..]`) can be
    /// spliced safely onto the reused prefix `[window_base .. splice_abs_line)`.
    #[must_use]
    pub fn can_splice_tail(&self, splice_abs_line: u64, window_base: u64, prev_base_line: u64, tail: &Self) -> bool {
        if self.sidebar_col.is_some()
            || tail.sidebar_col.is_some()
            || tail.invalidates_prefix
            || tail.layout.has_table_at_start
            || self.pi_user_band_bg != tail.pi_user_band_bg
        {
            return false;
        }
        let head_slid = window_base > prev_base_line;
        let prev_max_in_reused_prefix = self
            .layout
            .earliest_max_line_width_line
            .is_some_and(|line| line >= window_base && line < splice_abs_line)
            || self
                .layout
                .max_line_width_line
                .is_some_and(|line| line >= window_base && line < splice_abs_line);
        if self.layout.max_line_width > 0
            && tail.layout.max_line_width < self.layout.max_line_width
            && !prev_max_in_reused_prefix
        {
            // If every line achieving `max_line_width` either scrolled off the
            // top or lay in the rewritten tail and the new tail is narrower,
            // fall back once so wrapped-continuation / `mark_code` recompute
            // `width`.
            return false;
        }
        if head_slid
            && self.layout.has_ansi
            && !(self.layout.all_provisional_default_fg && self.layout.all_prose_default_fg)
        {
            return false;
        }
        if !layout_compatible_for_slice(&self.layout, &tail.layout, false) {
            return false;
        }
        // Check Claude Code redraw deduplication invariants.
        if let Some(splice_turn) = self.turn_keys.iter().find(|t| t.start_line == splice_abs_line)
            && splice_turn.had_redraw_seam_before
        {
            return false;
        }
        if !tail.pre_dedup_turn_keys.is_empty() && !self.turn_keys.is_empty() {
            let prefix_turns: Vec<&TurnDedupKey> = self
                .turn_keys
                .iter()
                .filter(|t| t.start_line >= window_base && t.start_line < splice_abs_line)
                .collect();
            let recent_prefix_start = prefix_turns.len().saturating_sub(6);
            let recent_prefix = &prefix_turns[recent_prefix_start..];
            for tt in &tail.pre_dedup_turn_keys {
                if let Some(ph) = tt.person_hash
                    && prefix_turns.iter().any(|pt| pt.person_hash == Some(ph))
                {
                    return false;
                }
                if let Some(sh) = tt.status_hash
                    && recent_prefix.iter().any(|pt| pt.status_hash == Some(sh))
                {
                    return false;
                }
            }
        }
        true
    }

    /// Build [`ReaderStability`] for a line-format reader pass and clamp
    /// [`Self::stable_before_line`] against all bounded look-back markers.
    #[must_use]
    pub(crate) fn for_line_format(
        window_base: u64,
        stable_before_rel: usize,
        layout: LayoutStability,
        invalidates_prefix: bool,
        has_open_fence: bool,
        clamp_indices: &[Option<usize>],
        last_active_start_line: Option<u64>,
    ) -> Self {
        let mut stability = Self {
            stable_before_line: Some(window_base.saturating_add(stable_before_rel as u64)),
            layout,
            invalidates_prefix,
            has_open_fence,
            sidebar_col: None,
            pi_user_band_bg: None,
            turn_keys: Vec::new(),
            pre_dedup_turn_keys: Vec::new(),
        };
        for idx in clamp_indices.iter().copied().flatten() {
            stability.clamp_stable_before(window_base.saturating_add(idx as u64));
        }
        if let Some(line) = last_active_start_line {
            stability.clamp_stable_before(line);
        }
        if let Some(line) = stability.layout.unstable_from_line {
            stability.clamp_stable_before(line);
        }
        stability
    }

    /// Merge stability metadata after a successful incremental splice so future
    /// revisions see the complete turn keys and layout bounds of the spliced
    /// document.
    #[must_use]
    pub fn merge_after_splice(
        &self,
        head: Option<&Self>,
        head_end_abs: u64,
        splice_abs_line: u64,
        tail: &Self,
    ) -> Self {
        let mut turn_keys = Vec::with_capacity(self.turn_keys.len() + tail.turn_keys.len());
        if let Some(h) = head {
            turn_keys.extend(h.turn_keys.iter().copied().filter(|t| t.start_line < head_end_abs));
        }
        turn_keys.extend(
            self.turn_keys
                .iter()
                .copied()
                .filter(|t| t.start_line >= head_end_abs && t.start_line < splice_abs_line),
        );
        turn_keys.extend(tail.turn_keys.iter().copied());

        let head_earliest_at_prev_max = head
            .filter(|h| h.layout.max_line_width == self.layout.max_line_width)
            .and_then(|h| h.layout.earliest_max_line_width_line)
            .filter(|&line| line < head_end_abs);
        let head_latest_at_prev_max = head
            .filter(|h| h.layout.max_line_width == self.layout.max_line_width)
            .and_then(|h| h.layout.max_line_width_line)
            .filter(|&line| line < head_end_abs);
        let middle_earliest = self
            .layout
            .earliest_max_line_width_line
            .filter(|&line| line >= head_end_abs && line < splice_abs_line);
        let middle_latest = self
            .layout
            .max_line_width_line
            .filter(|&line| line >= head_end_abs && line < splice_abs_line);
        let (max_line_width, earliest_max_line_width_line, max_line_width_line) =
            match tail.layout.max_line_width.cmp(&self.layout.max_line_width) {
                std::cmp::Ordering::Greater => (
                    tail.layout.max_line_width,
                    tail.layout.earliest_max_line_width_line,
                    tail.layout.max_line_width_line,
                ),
                std::cmp::Ordering::Equal => (
                    self.layout.max_line_width,
                    head_earliest_at_prev_max
                        .or(middle_earliest)
                        .or(middle_latest)
                        .or(tail.layout.earliest_max_line_width_line),
                    tail.layout
                        .max_line_width_line
                        .or(middle_latest)
                        .or(middle_earliest)
                        .or(head_latest_at_prev_max),
                ),
                std::cmp::Ordering::Less => (
                    self.layout.max_line_width,
                    head_earliest_at_prev_max.or(middle_earliest).or(middle_latest),
                    middle_latest.or(middle_earliest).or(head_latest_at_prev_max),
                ),
            };
        let min_soft_wrap_threshold = min_opt(
            min_opt(self.layout.min_soft_wrap_threshold, tail.layout.min_soft_wrap_threshold),
            head.and_then(|h| h.layout.min_soft_wrap_threshold),
        );

        let layout = LayoutStability {
            has_ansi: self.layout.has_ansi,
            has_styled_answer_lines: self.layout.has_styled_answer_lines || tail.layout.has_styled_answer_lines,
            provisional_prose_color: self.layout.provisional_prose_color,
            provisional_locked: self.layout.provisional_locked,
            all_provisional_default_fg: self.layout.all_provisional_default_fg
                && (!tail.layout.has_styled_answer_lines || tail.layout.all_provisional_default_fg)
                && head.is_none_or(|h| !h.layout.has_styled_answer_lines || h.layout.all_provisional_default_fg),
            prose_color: self.layout.prose_color,
            prose_color_locked: self.layout.prose_color_locked,
            all_prose_default_fg: self.layout.all_prose_default_fg
                && (!tail.layout.has_styled_answer_lines || tail.layout.all_prose_default_fg)
                && head.is_none_or(|h| !h.layout.has_styled_answer_lines || h.layout.all_prose_default_fg),
            max_line_width,
            earliest_max_line_width_line,
            max_line_width_line,
            min_soft_wrap_threshold,
            unstable_from_line: tail.layout.unstable_from_line,
            has_table_at_start: false,
        };

        Self {
            stable_before_line: tail.stable_before_line,
            layout,
            invalidates_prefix: false,
            has_open_fence: tail.has_open_fence,
            sidebar_col: tail.sidebar_col,
            pi_user_band_bg: self.pi_user_band_bg,
            turn_keys,
            pre_dedup_turn_keys: Vec::new(),
        }
    }
}

fn layout_compatible_for_slice(prev: &LayoutStability, slice: &LayoutStability, is_head: bool) -> bool {
    // Check wrapped-continuation / `mark_code` width sensitivity in both
    // directions regardless of ANSI styling.
    if prev
        .min_soft_wrap_threshold
        .is_some_and(|threshold| slice.max_line_width > threshold)
    {
        return false;
    }
    if slice
        .min_soft_wrap_threshold
        .is_some_and(|threshold| prev.max_line_width > threshold)
    {
        return false;
    }
    if !prev.has_ansi {
        return !slice.has_ansi;
    }
    let provisional_ok = prev.provisional_locked
        || (prev.provisional_prose_color == Some(TerminalColor::DefaultForeground)
            && prev.all_provisional_default_fg
            && (!slice.has_ansi
                || (slice.provisional_prose_color == Some(TerminalColor::DefaultForeground)
                    && slice.all_provisional_default_fg)));
    let prose_ok = prev.prose_color_locked
        || (prev.prose_color == Some(TerminalColor::DefaultForeground)
            && prev.all_prose_default_fg
            && (!slice.has_ansi
                || !slice.has_styled_answer_lines
                || (slice.prose_color == Some(TerminalColor::DefaultForeground) && slice.all_prose_default_fg)))
        || (prev.prose_color.is_none() && (!slice.has_ansi || slice.prose_color.is_none()));
    if !provisional_ok || !prose_ok {
        return false;
    }
    if is_head && !(prev.all_provisional_default_fg && prev.all_prose_default_fg) {
        return false;
    }
    if slice.has_ansi {
        if slice.has_styled_answer_lines
            && (slice.provisional_prose_color != prev.provisional_prose_color
                || (slice.prose_color.is_some() && slice.prose_color != prev.prose_color))
        {
            return false;
        }
        if !slice.has_styled_answer_lines && prev.provisional_prose_color != Some(TerminalColor::DefaultForeground) {
            return false;
        }
    }
    true
}

fn min_opt(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

/// FNV-1a 64-bit hash helper for turn deduplication keys.
#[must_use]
pub(crate) fn fnv64_str(text: &str) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = OFFSET;
    for &b in text.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(PRIME);
    }
    h
}
