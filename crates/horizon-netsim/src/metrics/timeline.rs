//! Clock-based blackout timeline owned by the single attached link controller.

use crate::NetSimError;
use crate::metrics::LinkStateSnapshot;
use crate::profile::GapSchedule;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GapSegment {
    start_ns: u64,
    end_ns: Option<u64>,
    gap: Option<GapSchedule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ManualBlackout {
    start_ns: u64,
    end_ns: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default)]
struct SegmentIntegration {
    count: u64,
    total_ns: u128,
    touches_start: bool,
    touches_end: bool,
}

#[derive(Debug, Default)]
struct IntegrationAcc {
    count: u64,
    total_ns: u128,
    prev_blackout_end_ns: Option<u64>,
}

impl IntegrationAcc {
    fn fold(&mut self, a: u64, b: u64, part: SegmentIntegration) {
        if part.count > 0 {
            let merged = self.prev_blackout_end_ns == Some(a) && part.touches_start;
            self.count = self.count.saturating_add(part.count - u64::from(merged));
            self.total_ns = self.total_ns.saturating_add(part.total_ns);
            self.prev_blackout_end_ns = part.touches_end.then_some(b);
        } else {
            self.prev_blackout_end_ns = None;
        }
    }
}

#[derive(Debug)]
pub(super) struct BlackoutTimeline {
    epoch_ns: u64,
    active_owner: Option<u64>,
    next_owner_id: u64,
    segments: Vec<GapSegment>,
    manual_blackouts: Vec<ManualBlackout>,
}

impl BlackoutTimeline {
    pub(super) fn new(start_ns: u64) -> Self {
        Self {
            epoch_ns: start_ns,
            active_owner: None,
            next_owner_id: 1,
            segments: Vec::new(),
            manual_blackouts: Vec::new(),
        }
    }

    pub(super) fn attach(&mut self, snapshot: LinkStateSnapshot, now_ns: u64) -> Result<u64, NetSimError> {
        if self.active_owner.is_some() {
            return Err(NetSimError::MetricsAlreadyAttached);
        }
        let owner_id = self.next_owner_id;
        self.next_owner_id = self.next_owner_id.wrapping_add(1).max(1);
        self.active_owner = Some(owner_id);

        let seg_start = self
            .segments
            .last()
            .and_then(|seg| seg.end_ns)
            .map_or(now_ns, |prev_end| now_ns.max(prev_end));
        self.segments.push(GapSegment {
            start_ns: seg_start,
            end_ns: None,
            gap: snapshot.gap,
        });
        if snapshot.manual_blackout {
            let manual_start = self
                .manual_blackouts
                .last()
                .and_then(|m| m.end_ns)
                .map_or(seg_start, |prev_end| seg_start.max(prev_end));
            self.manual_blackouts.push(ManualBlackout {
                start_ns: manual_start,
                end_ns: None,
            });
        }
        Ok(owner_id)
    }

    pub(super) fn detach(&mut self, owner_id: u64, now_ns: u64) -> bool {
        if self.active_owner != Some(owner_id) {
            return false;
        }
        self.active_owner = None;

        if let Some(last) = self.segments.last_mut()
            && last.end_ns.is_none()
        {
            let end_ns = now_ns.max(last.start_ns);
            if end_ns == last.start_ns {
                self.segments.pop();
            } else {
                last.end_ns = Some(end_ns);
            }
        }
        if let Some(last) = self.manual_blackouts.last_mut()
            && last.end_ns.is_none()
        {
            let end_ns = now_ns.max(last.start_ns);
            if end_ns == last.start_ns {
                self.manual_blackouts.pop();
            } else {
                last.end_ns = Some(end_ns);
            }
        }
        true
    }

    pub(super) fn set_gap_schedule(&mut self, owner_id: u64, gap: Option<GapSchedule>, now_ns: u64) {
        if self.active_owner != Some(owner_id) {
            return;
        }
        if let Some(last) = self.segments.last_mut()
            && last.end_ns.is_none()
        {
            if last.gap == gap {
                return;
            }
            let change_ns = now_ns.max(last.start_ns);
            if change_ns == last.start_ns {
                last.gap = gap;
                return;
            }
            last.end_ns = Some(change_ns);
            self.segments.push(GapSegment {
                start_ns: change_ns,
                end_ns: None,
                gap,
            });
        } else {
            let start_ns = self
                .segments
                .last()
                .and_then(|seg| seg.end_ns)
                .map_or(now_ns, |prev_end| now_ns.max(prev_end));
            self.segments.push(GapSegment {
                start_ns,
                end_ns: None,
                gap,
            });
        }
    }

    pub(super) fn set_manual_blackout(&mut self, owner_id: u64, active: bool, now_ns: u64) {
        if self.active_owner != Some(owner_id) {
            return;
        }
        if active {
            if self.manual_blackouts.last().is_some_and(|m| m.end_ns.is_none()) {
                return;
            }
            let seg_floor = self.segments.last().map_or(now_ns, |seg| now_ns.max(seg.start_ns));
            let start_ns = self
                .manual_blackouts
                .last()
                .and_then(|m| m.end_ns)
                .map_or(seg_floor, |prev_end| seg_floor.max(prev_end));
            self.manual_blackouts.push(ManualBlackout { start_ns, end_ns: None });
        } else if let Some(last) = self.manual_blackouts.last_mut()
            && last.end_ns.is_none()
        {
            let end_ns = now_ns.max(last.start_ns);
            if end_ns == last.start_ns {
                self.manual_blackouts.pop();
            } else {
                last.end_ns = Some(end_ns);
            }
        }
    }

    pub(super) fn reset(&mut self, now_ns: u64) {
        self.epoch_ns = now_ns;
        self.segments.retain_mut(|seg| {
            if let Some(end_ns) = seg.end_ns
                && end_ns <= now_ns
            {
                return false;
            }
            seg.start_ns = seg.start_ns.max(now_ns);
            true
        });
        self.manual_blackouts.retain_mut(|m| {
            if let Some(end_ns) = m.end_ns
                && end_ns <= now_ns
            {
                return false;
            }
            m.start_ns = m.start_ns.max(now_ns);
            true
        });
    }

    fn is_in_progress(&self, now_ns: u64) -> bool {
        if self.active_owner.is_none() {
            return false;
        }
        let manual_active = self
            .manual_blackouts
            .iter()
            .any(|m| m.start_ns <= now_ns && m.end_ns.is_none_or(|e| now_ns < e));
        let gap_active = self
            .segments
            .iter()
            .rev()
            .find(|seg| seg.start_ns <= now_ns && seg.end_ns.is_none_or(|e| now_ns < e))
            .is_some_and(|seg| is_in_gap(seg.gap, now_ns));
        manual_active || gap_active
    }

    pub(super) fn evaluate(&self, now_ns: u64) -> (u64, u64, u64, bool) {
        let elapsed_ms = now_ns.saturating_sub(self.epoch_ns) / 1_000_000;
        let in_progress = self.is_in_progress(now_ns);
        if now_ns <= self.epoch_ns {
            return (elapsed_ms, 0, 0, in_progress);
        }

        let mut acc = IntegrationAcc::default();
        if self.manual_blackouts.is_empty() {
            for seg in &self.segments {
                let a = seg.start_ns.max(self.epoch_ns);
                let b = seg.end_ns.unwrap_or(now_ns).min(now_ns);
                if a >= b {
                    continue;
                }
                let part = seg
                    .gap
                    .map_or_else(SegmentIntegration::default, |gap| integrate_gap_segment(a, b, gap));
                acc.fold(a, b, part);
            }
        } else {
            let manuals = self.merged_manual_intervals(now_ns);
            for seg in &self.segments {
                let a = seg.start_ns.max(self.epoch_ns);
                let b = seg.end_ns.unwrap_or(now_ns).min(now_ns);
                if a >= b {
                    continue;
                }
                integrate_segment_with_manuals(&mut acc, a, b, seg.gap, &manuals);
            }
        }

        let total_ms = u64::try_from(acc.total_ns / 1_000_000).unwrap_or(u64::MAX);
        (elapsed_ms, acc.count, total_ms, in_progress)
    }

    fn merged_manual_intervals(&self, now_ns: u64) -> Vec<(u64, u64)> {
        let mut intervals: Vec<(u64, u64)> = self
            .manual_blackouts
            .iter()
            .filter_map(|m| {
                let s = m.start_ns.max(self.epoch_ns);
                let e = m.end_ns.unwrap_or(now_ns).min(now_ns);
                (s < e).then_some((s, e))
            })
            .collect();
        intervals.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(intervals.len());
        for (s, e) in intervals {
            if let Some(last) = merged.last_mut()
                && s <= last.1
            {
                last.1 = last.1.max(e);
            } else {
                merged.push((s, e));
            }
        }
        merged
    }
}

fn integrate_segment_with_manuals(
    acc: &mut IntegrationAcc,
    a: u64,
    b: u64,
    gap: Option<GapSchedule>,
    manuals: &[(u64, u64)],
) {
    let mut cursor = a;
    for &(ms, me) in manuals {
        if me <= cursor {
            continue;
        }
        if ms >= b {
            break;
        }
        if ms > cursor {
            let part = gap.map_or_else(SegmentIntegration::default, |g| integrate_gap_segment(cursor, ms, g));
            acc.fold(cursor, ms, part);
            cursor = ms;
        }
        let m_end = me.min(b);
        if m_end > cursor {
            acc.fold(
                cursor,
                m_end,
                SegmentIntegration {
                    count: 1,
                    total_ns: u128::from(m_end - cursor),
                    touches_start: true,
                    touches_end: true,
                },
            );
            cursor = m_end;
        }
    }
    if cursor < b {
        let part = gap.map_or_else(SegmentIntegration::default, |g| integrate_gap_segment(cursor, b, g));
        acc.fold(cursor, b, part);
    }
}

fn is_in_gap(gap: Option<GapSchedule>, now_ns: u64) -> bool {
    let Some(g) = gap else {
        return false;
    };
    if g.interval_ms == 0 || g.duration_ms == 0 {
        return false;
    }
    let interval_ns = u128::from(g.interval_ms) * 1_000_000;
    let duration_ns = u128::from(g.duration_ms) * 1_000_000;
    let cycle_ns = interval_ns + duration_ns;
    (u128::from(now_ns) % cycle_ns) >= interval_ns
}

fn integrate_gap_segment(a: u64, b: u64, gap: GapSchedule) -> SegmentIntegration {
    if a >= b || gap.interval_ms == 0 || gap.duration_ms == 0 {
        return SegmentIntegration::default();
    }
    let interval_ns = u128::from(gap.interval_ms) * 1_000_000;
    let duration_ns = u128::from(gap.duration_ms) * 1_000_000;
    let cycle_ns = interval_ns + duration_ns;
    let a128 = u128::from(a);
    let b128 = u128::from(b);

    if b128 <= interval_ns {
        return SegmentIntegration::default();
    }
    let k_min = a128 / cycle_ns;
    let k_max = (b128 - 1 - interval_ns) / cycle_ns;
    if k_min > k_max {
        return SegmentIntegration::default();
    }

    let count = u64::try_from(k_max - k_min + 1).unwrap_or(u64::MAX);
    if k_min == k_max {
        let w_start = k_min * cycle_ns + interval_ns;
        let w_end = (k_min + 1) * cycle_ns;
        let clipped_start = w_start.max(a128);
        let clipped_end = w_end.min(b128);
        return SegmentIntegration {
            count,
            total_ns: clipped_end.saturating_sub(clipped_start),
            touches_start: w_start <= a128,
            touches_end: w_end >= b128,
        };
    }

    let first_start = k_min * cycle_ns + interval_ns;
    let first_end = (k_min + 1) * cycle_ns;
    let first_ns = first_end - first_start.max(a128);

    let last_start = k_max * cycle_ns + interval_ns;
    let last_end = (k_max + 1) * cycle_ns;
    let last_ns = last_end.min(b128) - last_start;

    let mid_ns = (k_max - k_min - 1) * duration_ns;

    SegmentIntegration {
        count,
        total_ns: first_ns + mid_ns + last_ns,
        touches_start: first_start <= a128,
        touches_end: last_end >= b128,
    }
}
