//! Pure page-window range arithmetic and release selection (fixing B4).
//!
//! Memory is bounded by releasing far older pages outside a caller-supplied
//! keep-range on either side, rather than by draining the oldest blocks above
//! a block cap.

/// Half-open absolute terminal log line range `[start_line, end_line)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LineRange {
    /// Inclusive starting absolute line number.
    pub start_line: u64,
    /// Exclusive ending absolute line number.
    pub end_line: u64,
}

impl LineRange {
    /// Construct a half-open line range `[start_line, end_line)`.
    ///
    /// If `end_line < start_line`, the range normalizes to an empty range at
    /// `start_line`.
    #[must_use]
    pub const fn new(start_line: u64, end_line: u64) -> Self {
        let clamped_end = if end_line < start_line { start_line } else { end_line };
        Self {
            start_line,
            end_line: clamped_end,
        }
    }

    /// Return `true` when the range contains zero lines.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start_line >= self.end_line
    }

    /// Number of logical terminal lines covered by this range.
    #[must_use]
    pub const fn len(self) -> u64 {
        self.end_line.saturating_sub(self.start_line)
    }

    /// Return `true` when `line` lies inside `[start_line, end_line)`.
    #[must_use]
    pub const fn contains_line(self, line: u64) -> bool {
        line >= self.start_line && line < self.end_line
    }

    /// Return `true` when `self` and `other` share at least one line.
    #[must_use]
    pub const fn overlaps(self, other: Self) -> bool {
        !self.is_empty() && !other.is_empty() && self.start_line < other.end_line && other.start_line < self.end_line
    }

    /// Line distance between `self` and `other` (`0` when overlapping or
    /// abutting at a shared edge).
    ///
    /// When `other` is empty, measures distance to the anchor point
    /// `other.start_line`.
    #[must_use]
    pub const fn distance_to(self, other: Self) -> u64 {
        if other.is_empty() {
            let anchor = other.start_line;
            if self.end_line <= anchor {
                anchor - self.end_line
            } else {
                self.start_line.saturating_sub(anchor)
            }
        } else if self.end_line <= other.start_line {
            other.start_line - self.end_line
        } else {
            self.start_line.saturating_sub(other.end_line)
        }
    }
}

/// Descriptor of one loaded page passed to [`select_pages_to_release`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageWindowEntry {
    /// Absolute terminal line range covered by this page.
    pub range: LineRange,
    /// Whether this entry is the live tail page (never released by this layer).
    pub is_tail: bool,
}

/// Given loaded page descriptors (`pages`), a `keep_range` (such as the visible
/// viewport plus overscan/prefetch margin), and `max_older_pages` (provisional
/// default [`super::MAX_LOADED_HISTORY_PAGES`]), return sorted indices into
/// `pages` of pages to release.
///
/// Guarantees:
/// - Never selects any entry with `is_tail == true`.
/// - Never selects any entry whose `range` overlaps `keep_range`.
/// - Releases far pages on either side of `keep_range` (largest distance first;
///   deterministic tie-break toward smaller `start_line`, then smaller index).
#[must_use]
pub fn select_pages_to_release(pages: &[PageWindowEntry], keep_range: LineRange, max_older_pages: usize) -> Vec<usize> {
    let older_count = pages.iter().filter(|entry| !entry.is_tail).count();
    let excess = older_count.saturating_sub(max_older_pages);
    if excess == 0 {
        return Vec::new();
    }

    let mut candidates: Vec<(u64, u64, usize)> = pages
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.is_tail && !entry.range.overlaps(keep_range))
        .map(|(idx, entry)| (entry.range.distance_to(keep_range), entry.range.start_line, idx))
        .collect();

    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
    candidates.truncate(excess);

    let mut indices: Vec<usize> = candidates.into_iter().map(|(_, _, idx)| idx).collect();
    indices.sort_unstable();
    indices
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::paged::MAX_LOADED_HISTORY_PAGES;

    #[test]
    fn line_range_overlaps_and_distance_cover_edge_cases() {
        let a = LineRange::new(10, 20);
        let b = LineRange::new(20, 30);
        let c = LineRange::new(15, 25);
        let empty = LineRange::new(25, 20);
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);
        assert!(a.contains_line(10));
        assert!(!a.contains_line(20));
        assert!(!a.overlaps(b));
        assert_eq!(a.distance_to(b), 0);
        assert!(a.overlaps(c));
        assert_eq!(a.distance_to(c), 0);
        assert_eq!(a.distance_to(LineRange::new(30, 40)), 10);
        assert_eq!(LineRange::new(30, 40).distance_to(a), 10);
        assert_eq!(a.distance_to(LineRange::new(25, 25)), 5);
        assert_eq!(a.distance_to(LineRange::new(15, 15)), 0);
        assert_eq!(a.distance_to(LineRange::new(4, 4)), 6);
    }

    #[test]
    fn select_pages_to_release_protects_keep_range_and_tail_and_releases_either_side() {
        let mut entries: Vec<PageWindowEntry> = (0..20u64)
            .map(|i| PageWindowEntry {
                range: LineRange::new(i * 512, (i + 1) * 512),
                is_tail: false,
            })
            .collect();
        entries.push(PageWindowEntry {
            range: LineRange::new(20 * 512, 21 * 512),
            is_tail: true,
        });

        let keep_tail = LineRange::new(19 * 512, 21 * 512);
        assert_eq!(
            select_pages_to_release(&entries, keep_tail, MAX_LOADED_HISTORY_PAGES),
            vec![0, 1, 2, 3]
        );

        let keep_top = LineRange::new(0, 1024);
        let rel_top = select_pages_to_release(&entries, keep_top, MAX_LOADED_HISTORY_PAGES);
        assert_eq!(rel_top, vec![16, 17, 18, 19]);
        assert!(!rel_top.contains(&20));

        let keep_mid = LineRange::new(10 * 512, 11 * 512);
        let rel_mid = select_pages_to_release(&entries, keep_mid, MAX_LOADED_HISTORY_PAGES);
        assert_eq!(rel_mid.len(), 4);
        assert!(rel_mid.contains(&0));
        assert!(rel_mid.contains(&19));
        assert!(!rel_mid.contains(&10));
        assert!(!rel_mid.contains(&20));
    }
}
