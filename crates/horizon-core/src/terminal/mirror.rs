use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, mpsc};
use std::time::{Duration, Instant};

use alacritty_terminal::grid::{Dimensions as _, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{self, Term, TermMode};
use alacritty_terminal::vte::ansi;
use horizon_sync_protocol::{
    INPUT_MODE_ALT_SCREEN, MAX_SYNC_SCROLLBACK_LINES, MAX_TERMINAL_COLS, MAX_TERMINAL_ROWS, PanelMirrorState,
};

use super::input_modes::{INPUT_MODE_RESET, input_mode_vt_bytes};
use super::{OutputWakeState, PendingClipboard, RuntimeTitle, Terminal, TerminalDimensions, TerminalEventProxy};
use crate::sync::{EchoPredictor, PredictGridState, PredictedChar};

const MODE_RESET: &[u8] =
    b"\x1b[?1l\x1b>\x1b[?6l\x1b[r\x1b(B\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\x1b[?1049l\x1b[0m\x1b[?7l";
const MAX_INCREMENTAL_APPEND_LINES: u64 = 2_048;
const MAX_MIRROR_FRONT_DEBT: u64 = 512;

type TermArc = Arc<FairMutex<Term<TerminalEventProxy>>>;
type WakeArc = Arc<OutputWakeState>;
type MirrorMeta = (u16, u16, bool, bool);
type SinkLock = Mutex<Option<SyncMirrorInputSink>>;
pub type SyncMirrorInputSink = Arc<dyn Fn(&[u8]) + Send + Sync>;
pub(crate) type WeakMirrorHandle = Weak<SyncMirrorShared>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MirrorStamp {
    epoch: u64,
    base: u64,
    tail: u64,
    sb_len: u64,
    screen_rev: u64,
    rows: u16,
    cols: u16,
}

#[derive(Clone, Copy, Debug, Default)]
struct AppliedMirror {
    stamp: MirrorStamp,
    front_debt: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MirrorApplyMode {
    Full,
    ScreenOnly,
    Append { append_lines: usize, dropped_front: u64 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MirrorHistoryMeta {
    live_epoch: u64,
    live_tail: u64,
    summary_epoch: u64,
    summary_history_lines: u64,
    scrollback_limit: Option<usize>,
}

impl MirrorHistoryMeta {
    fn effective_limit(self, fallback_limit: usize) -> usize {
        self.scrollback_limit
            .unwrap_or(fallback_limit)
            .clamp(1, MAX_SYNC_SCROLLBACK_LINES)
    }

    fn effective_counts(self, local_history: usize, fallback_limit: usize) -> (usize, usize) {
        let limit = self.effective_limit(fallback_limit);
        let summary_hist = usize::try_from(self.summary_history_lines).unwrap_or(usize::MAX);
        let remote_hist = if self.live_epoch > 0 {
            let live_hist = usize::try_from(self.live_tail).unwrap_or(usize::MAX);
            match self.summary_epoch.cmp(&self.live_epoch) {
                std::cmp::Ordering::Greater => summary_hist,
                std::cmp::Ordering::Equal => live_hist.max(summary_hist),
                std::cmp::Ordering::Less => live_hist,
            }
        } else if self.summary_history_lines > 0 {
            summary_hist
        } else {
            local_history
        };
        (remote_hist.max(local_history).min(limit), limit)
    }
}

pub(crate) struct SyncMirrorShared {
    term: TermArc,
    output_wake: WakeArc,
    applied: Mutex<AppliedMirror>,
    meta: Mutex<MirrorMeta>,
    history: Mutex<MirrorHistoryMeta>,
    dims: AtomicU32,
    revision: AtomicU64,
    replayed_scrollback_lines: AtomicU64,
    alt_screen: AtomicBool,
    input_sink: SinkLock,
    predictor: Mutex<EchoPredictor>,
}

fn pack_dims(rows: u16, cols: u16) -> u32 {
    (u32::from(rows) << 16) | u32::from(cols)
}

fn unpack_dims(packed: u32) -> (u16, u16) {
    let rows = u16::try_from((packed >> 16) & 0xffff).unwrap_or(24);
    let cols = u16::try_from(packed & 0xffff).unwrap_or(80);
    (rows, cols)
}

fn lock_unpoison<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Thread-safe driver handle updating a PTY-less mirror [`Terminal`] from [`PanelMirrorState`].
#[derive(Clone)]
pub struct SyncMirrorHandle(Arc<SyncMirrorShared>);

impl SyncMirrorHandle {
    pub(crate) fn downgrade(&self) -> WeakMirrorHandle {
        Arc::downgrade(&self.0)
    }
    pub(crate) fn from_weak(weak: &WeakMirrorHandle) -> Option<Self> {
        weak.upgrade().map(Self)
    }

    /// Total scrollback lines written into VT bytes by this handle across all applies.
    #[doc(hidden)]
    #[must_use]
    pub fn replayed_scrollback_lines(&self) -> u64 {
        self.0.replayed_scrollback_lines.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) fn front_debt(&self) -> u64 {
        lock_unpoison(&self.0.applied).front_debt
    }

    #[must_use]
    pub fn apply_mirror_state(&self, state: &PanelMirrorState) -> bool {
        let mut applied = lock_unpoison(&self.0.applied);
        let m0 = *lock_unpoison(&self.0.meta);
        let (r_in, c_in) = state
            .screen()
            .map_or((u32::from(m0.0), u32::from(m0.1)), |s| (s.rows, s.cols));
        let (rows, cols) = (
            clamp_dim(r_in, 1, MAX_TERMINAL_ROWS, 24),
            clamp_dim(c_in, 2, MAX_TERMINAL_COLS, 80),
        );
        let (ep, base, tail) = (state.epoch(), state.base_line_no(), state.tail_line_no());
        let sb_len = state.scrollback().len() as u64;
        let next = MirrorStamp {
            epoch: ep,
            base,
            tail,
            sb_len,
            screen_rev: state.known_screen_rev(),
            rows,
            cols,
        };
        if applied.stamp == next {
            return false;
        }
        let prev = *applied;
        let mode = select_apply_mode(prev, next);
        let (vt_bytes, replayed_lines) = build_mirror_vt_bytes(state, rows, cols, mode);
        let alt_screen = state
            .screen()
            .is_some_and(|scr| (scr.input_modes & INPUT_MODE_ALT_SCREEN) != 0);
        let next_front_debt = {
            let mut term = self.0.term.lock();
            let prev_off = term.grid().display_offset();
            let prev_hist = term.grid().history_size();
            if term.grid().screen_lines() != usize::from(rows) || term.grid().columns() != usize::from(cols) {
                term.resize(TerminalDimensions::new(rows, cols));
            }
            ansi::Processor::<ansi::StdSyncHandler>::default().advance(&mut *term, &vt_bytes);
            let after_hist = term.grid().history_size();
            if prev.stamp.epoch > 0 && prev.stamp.epoch == next.epoch && prev_off > 0 {
                let added = usize::try_from(next.tail.saturating_sub(prev.stamp.tail)).unwrap_or(0);
                let target = prev_off.saturating_add(added).min(after_hist);
                let cur_i = i32::try_from(term.grid().display_offset()).unwrap_or(0);
                let delta = i32::try_from(target).unwrap_or(0).saturating_sub(cur_i);
                if delta != 0 {
                    term.scroll_display(Scroll::Delta(delta));
                }
            }
            self.0.dims.store(pack_dims(rows, cols), Ordering::Release);
            self.0.alt_screen.store(alt_screen, Ordering::Release);
            self.0.revision.fetch_add(1, Ordering::AcqRel);
            next_front_debt_after_apply(mode, prev.front_debt, prev_hist, after_hist)
        };
        if replayed_lines > 0 {
            self.0
                .replayed_scrollback_lines
                .fetch_add(replayed_lines, Ordering::Relaxed);
        }
        {
            let mut history = lock_unpoison(&self.0.history);
            (history.live_epoch, history.live_tail) = (ep, tail);
        }
        *applied = AppliedMirror {
            stamp: next,
            front_debt: next_front_debt,
        };
        let mut m = lock_unpoison(&self.0.meta);
        (m.0, m.1, m.3) = (rows, cols, true);
        drop(m);
        self.0.output_wake.wake_on_event();
        true
    }

    pub fn set_remote_history(&self, epoch: u64, history_lines: u64, scrollback_limit: u32) {
        let mut history = lock_unpoison(&self.0.history);
        let prev = *history;
        if scrollback_limit > 0 {
            let lim = usize::try_from(scrollback_limit)
                .unwrap_or(MAX_SYNC_SCROLLBACK_LINES)
                .clamp(1, MAX_SYNC_SCROLLBACK_LINES);
            history.scrollback_limit = Some(lim);
        }
        if epoch > 0 && epoch >= history.summary_epoch {
            history.summary_epoch = epoch;
            history.summary_history_lines = history_lines;
        } else if epoch == 0 && history.summary_epoch == 0 {
            history.summary_history_lines = history_lines;
        }
        let changed = *history != prev;
        drop(history);
        if changed {
            lock_unpoison(&self.0.meta).3 = true;
            self.0.output_wake.wake_on_event();
        }
    }

    pub fn set_exited(&self, exited: bool) {
        let mut m = lock_unpoison(&self.0.meta);
        if std::mem::replace(&mut m.2, exited) != exited {
            m.3 = true;
            drop(m);
            self.0.output_wake.wake_on_event();
        }
    }

    pub fn set_input_sink(&self, sink: Option<SyncMirrorInputSink>) {
        *lock_unpoison(&self.0.input_sink) = sink;
    }

    pub(super) fn forward_input(&self, bytes: &[u8]) {
        if let Some(cb) = (!bytes.is_empty())
            .then(|| lock_unpoison(&self.0.input_sink).clone())
            .flatten()
        {
            cb(bytes);
        }
    }
}

impl Terminal {
    /// Construct a PTY-less mirror [`Terminal`] paired with a [`SyncMirrorHandle`].
    #[must_use]
    pub fn spawn_synced_mirror(rows: u16, cols: u16, scrollback_limit: usize) -> (Self, SyncMirrorHandle) {
        let rows = clamp_dim(u32::from(rows), 1, MAX_TERMINAL_ROWS, 24);
        let cols = clamp_dim(u32::from(cols), 2, MAX_TERMINAL_COLS, 80);
        let scrollback_limit = scrollback_limit.clamp(1, MAX_SYNC_SCROLLBACK_LINES);
        let cfg = term::Config {
            scrolling_history: scrollback_limit,
            kitty_keyboard: true,
            ..term::Config::default()
        };
        let (event_tx, event_rx) = mpsc::channel();
        let output_wake = Arc::new(OutputWakeState::default());
        let dims = TerminalDimensions::new(rows, cols);
        let proxy = TerminalEventProxy::exit_only(event_tx, Arc::clone(&output_wake));
        let term = Arc::new(FairMutex::new(Term::new(cfg, &dims, proxy)));
        let sh = SyncMirrorShared {
            term: Arc::clone(&term),
            output_wake: Arc::clone(&output_wake),
            applied: Mutex::new(AppliedMirror::default()),
            meta: Mutex::new((rows, cols, false, false)),
            history: Mutex::new(MirrorHistoryMeta {
                scrollback_limit: Some(scrollback_limit),
                ..MirrorHistoryMeta::default()
            }),
            dims: AtomicU32::new(pack_dims(rows, cols)),
            revision: AtomicU64::new(0),
            replayed_scrollback_lines: AtomicU64::new(0),
            alt_screen: AtomicBool::new(false),
            input_sink: Mutex::new(None),
            predictor: Mutex::new(EchoPredictor::default()),
        };
        let handle = SyncMirrorHandle(Arc::new(sh));
        let terminal = Self {
            work_continuation: crate::agent_work::WorkContinuation::default(),
            shutdown_complete: Arc::new(AtomicBool::new(true)),
            work_owner: None,
            output_wake,
            term,
            event_sender: None,
            sync_mirror: Some(handle.clone()),
            pending_start_input: None,
            event_rx,
            event_loop_handle: None,
            child_pid: None,
            child_start_time: Arc::new(std::sync::OnceLock::new()),
            holder: None,
            kept_through_restart: false,
            rows,
            cols,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit,
            title: RuntimeTitle::default(),
            pending_clipboard: PendingClipboard::default(),
            pending_pty_resize: None,
            pty_resized: false,
            pty_resize_count: 0,
            child_exited: false,
            child_exit_status: None,
            answered_query: false,
        };
        (terminal, handle)
    }

    #[must_use]
    pub fn is_synced_mirror(&self) -> bool {
        self.sync_mirror.is_some()
    }

    /// Whether a synced mirror terminal is currently displaying the alternate screen buffer.
    #[must_use]
    pub(crate) fn is_synced_mirror_alt_screen(&self) -> bool {
        self.sync_mirror
            .as_ref()
            .is_some_and(|mirror| mirror.0.alt_screen.load(Ordering::Acquire))
    }

    /// Live `(rows, cols)` of a mirror terminal's underlying grid, updated atomically with grid resizes.
    #[must_use]
    pub fn mirror_dimensions(&self) -> Option<(u16, u16)> {
        self.sync_mirror
            .as_ref()
            .map(|mirror| unpack_dims(mirror.0.dims.load(Ordering::Acquire)))
    }

    /// Monotonic revision bumped inside the mirror grid lock whenever a new mirror state is applied.
    #[must_use]
    pub fn mirror_revision(&self) -> u64 {
        self.sync_mirror
            .as_ref()
            .map_or(0, |mirror| mirror.0.revision.load(Ordering::Acquire))
    }

    /// Reconciles local echo predictions against the mirror's latest grid state and expiry.
    pub fn reconcile_mirror_predictions(&self, now: Instant, max_age: Duration) {
        let Some(mirror) = &self.sync_mirror else {
            return;
        };
        let term = mirror.0.term.lock();
        let grid = term.grid();
        let state = predict_grid_state(mirror, &term);
        let mut predictor = lock_unpoison(&mirror.0.predictor);
        predictor.reconcile(state, now, max_age, |row, col| {
            let line = Line(i32::try_from(row).ok()?);
            (row < state.rows && col < state.cols).then(|| grid[line][Column(col)].c)
        });
    }

    /// Records printable UTF-8 text typed into this mirrored terminal for local echo prediction.
    pub fn record_mirror_predicted_text(&self, text: &str, now: Instant) {
        let Some(mirror) = &self.sync_mirror else {
            return;
        };
        let term = mirror.0.term.lock();
        let state = predict_grid_state(mirror, &term);
        drop(term);
        lock_unpoison(&mirror.0.predictor).on_text(text, state, now);
    }

    /// Records a plain Backspace key on this mirrored terminal for local echo prediction.
    pub fn record_mirror_predicted_backspace(&self) {
        let Some(mirror) = &self.sync_mirror else {
            return;
        };
        let term = mirror.0.term.lock();
        let state = predict_grid_state(mirror, &term);
        drop(term);
        lock_unpoison(&mirror.0.predictor).on_backspace(state);
    }

    /// Drops any pending local echo predictions and returns to the hidden state.
    pub fn reset_mirror_predictor(&self) {
        let Some(mirror) = &self.sync_mirror else {
            return;
        };
        lock_unpoison(&mirror.0.predictor).reset_hidden();
    }

    /// Visits the currently visible predicted characters with zero per-frame allocations.
    pub fn with_mirror_visible_predictions<R>(&self, f: impl FnOnce(&[PredictedChar]) -> R) -> R {
        let Some(mirror) = &self.sync_mirror else {
            return f(&[]);
        };
        let predictor = lock_unpoison(&mirror.0.predictor);
        f(predictor.visible_predictions())
    }

    /// Returns the delay until the oldest pending prediction expires, if any.
    #[must_use]
    pub fn mirror_prediction_repaint_after(&self, now: Instant, max_age: Duration) -> Option<Duration> {
        let mirror = self.sync_mirror.as_ref()?;
        lock_unpoison(&mirror.0.predictor).next_expiry_delay(now, max_age)
    }

    /// `(history_lines, scrollback_limit)` for the panel titlebar history meter.
    ///
    /// Mirrors report the source terminal's scrollback count and limit even when
    /// only a recent scrollback page is currently hydrated in the local grid.
    #[must_use]
    pub fn history_meter_counts(&self) -> (usize, usize) {
        let local_history = self.history_size();
        match &self.sync_mirror {
            Some(mirror) => lock_unpoison(&mirror.0.history).effective_counts(local_history, self.scrollback_limit),
            None => (local_history, self.scrollback_limit),
        }
    }

    pub(super) fn sync_mirror_events(&mut self) -> bool {
        let Some(mirror) = &self.sync_mirror else { return false };
        let mut m = lock_unpoison(&mirror.0.meta);
        (self.rows, self.cols, self.child_exited) = (m.0, m.1, m.2);
        let dirty = std::mem::take(&mut m.3);
        drop(m);
        if let Some(limit) = lock_unpoison(&mirror.0.history).scrollback_limit {
            self.scrollback_limit = limit;
        }
        dirty
    }
}

fn predict_grid_state(mirror: &SyncMirrorHandle, term: &Term<TerminalEventProxy>) -> PredictGridState {
    let grid = term.grid();
    let cursor = grid.cursor.point;
    PredictGridState {
        revision: mirror.0.revision.load(Ordering::Acquire),
        rows: grid.screen_lines(),
        cols: grid.columns(),
        cursor_row: usize::try_from(cursor.line.0).unwrap_or(0),
        cursor_col: cursor.column.0,
        cursor_visible: term.mode().contains(TermMode::SHOW_CURSOR),
        alt_screen: mirror.0.alt_screen.load(Ordering::Acquire) || term.mode().contains(TermMode::ALT_SCREEN),
        display_offset: grid.display_offset(),
    }
}

fn clamp_dim(val: u32, min: u32, max: u32, fallback: u16) -> u16 {
    u16::try_from(val.clamp(min, max)).unwrap_or(fallback)
}

fn select_apply_mode(prev: AppliedMirror, next: MirrorStamp) -> MirrorApplyMode {
    let p = prev.stamp;
    if p.epoch > 0 && p.epoch == next.epoch && p.rows == next.rows && p.cols == next.cols {
        if p.base == next.base && p.tail == next.tail && p.sb_len == next.sb_len {
            return MirrorApplyMode::ScreenOnly;
        }
        if next.base >= p.base && next.tail >= p.tail {
            let k = next.tail - p.tail;
            let d = next.base - p.base;
            if k <= MAX_INCREMENTAL_APPEND_LINES
                && k <= next.sb_len
                && prev.front_debt.saturating_add(d) <= MAX_MIRROR_FRONT_DEBT
                && let Ok(append_lines) = usize::try_from(k)
            {
                return MirrorApplyMode::Append {
                    append_lines,
                    dropped_front: d,
                };
            }
        }
    }
    MirrorApplyMode::Full
}

fn next_front_debt_after_apply(mode: MirrorApplyMode, prev_debt: u64, prev_hist: usize, after_hist: usize) -> u64 {
    match mode {
        MirrorApplyMode::Full => 0,
        MirrorApplyMode::ScreenOnly => prev_debt,
        MirrorApplyMode::Append {
            append_lines,
            dropped_front,
        } => {
            let evicted = prev_hist.saturating_add(append_lines).saturating_sub(after_hist) as u64;
            prev_debt.saturating_add(dropped_front).saturating_sub(evicted)
        }
    }
}

fn build_mirror_vt_bytes(state: &PanelMirrorState, rows: u16, cols: u16, mode: MirrorApplyMode) -> (Vec<u8>, u64) {
    let sb = state.scrollback();
    let (clear_seq, skip, count) = match mode {
        MirrorApplyMode::Full => (b"\x1b[H\x1b[J\x1b[3J".as_slice(), 0, sb.len()),
        MirrorApplyMode::ScreenOnly => (b"\x1b[H\x1b[J".as_slice(), sb.len(), 0),
        MirrorApplyMode::Append { append_lines, .. } => {
            let count = append_lines.min(sb.len());
            (b"\x1b[H\x1b[J".as_slice(), sb.len().saturating_sub(count), count)
        }
    };
    let extra = count.saturating_mul(48);
    let mut buf = Vec::with_capacity(extra.saturating_add(1_024).min(524_288));
    buf.extend_from_slice(MODE_RESET);
    buf.extend_from_slice(INPUT_MODE_RESET);
    buf.extend_from_slice(clear_seq);
    if count > 0 {
        for (i, line) in sb.range(skip..).enumerate() {
            if i > 0 {
                buf.extend_from_slice(b"\x1b[0m\r\n");
            }
            buf.extend_from_slice(line.as_bytes());
        }
        (0..rows).for_each(|_| buf.extend_from_slice(b"\x1b[0m\r\n"));
    }
    write_mirror_screen_vt_bytes(&mut buf, state.screen(), rows, cols);
    (buf, count as u64)
}

fn write_mirror_screen_vt_bytes(
    buf: &mut Vec<u8>,
    screen: Option<&horizon_sync_protocol::ScreenSnapshot>,
    rows: u16,
    cols: u16,
) {
    if let Some(scr) = screen {
        for (r, l) in scr.lines.iter().take(usize::from(rows)).enumerate() {
            if !l.is_empty() {
                let _ = write!(buf, "\x1b[{};1H{l}\x1b[0m", r + 1);
            }
        }
        let cr = scr.cursor_row.min(u32::from(rows).saturating_sub(1)) + 1;
        let cc = scr.cursor_col.min(u32::from(cols).saturating_sub(1)) + 1;
        let vis = if scr.cursor_visible { 'h' } else { 'l' };
        let _ = write!(buf, "\x1b[{cr};{cc}H\x1b[?7h\x1b[?25{vis}");
        buf.extend(input_mode_vt_bytes(scr.input_modes));
    } else {
        buf.extend_from_slice(b"\x1b[H\x1b[?7h\x1b[?25h");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::GridScrollTracker;
    use alacritty_terminal::index::{Column, Line};
    use horizon_sync_protocol::{
        EnvelopePayload, LineLogBatch, ScreenSnapshot, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
    };

    #[test]
    fn screen_only_updates_clear_viewport_without_growing_history() {
        let (mut tm, h) = Terminal::spawn_synced_mirror(4, 30, 50);
        let (mut st, mut lb) = (PanelMirrorState::new("n", "p"), LineLogBatch::default());
        (lb.node_id, lb.panel_id, lb.epoch, lb.lines) = ("n".into(), "p".into(), 1, vec!["s0".into(), "s1".into()]);
        let _ = st.apply_line_log_batch(&lb);
        for (rev, l0) in [(1, "old-1"), (2, "wide-0123456789012345678901234"), (3, "live-3")] {
            let mut sc = ScreenSnapshot::default();
            (sc.node_id, sc.panel_id, sc.epoch, sc.tail_line_no) = ("n".into(), "p".into(), 1, 2);
            (sc.screen_rev, sc.rows, sc.cols, sc.lines) = (rev, 4, 30, vec![l0.into(), "tail".into()]);
            let _ = st.apply_screen_snapshot(&sc);
            assert!(h.apply_mirror_state(&st));
            let _ = (rev == 1).then(|| tm.set_scrollback(1));
            let gd = tm.term.lock();
            assert_eq!((gd.grid().history_size(), gd.grid().display_offset()), (2, 1));
        }
        let txt = tm.full_text_lines(20).0.join("\n");
        assert!(txt.contains("s0") && txt.contains("live-3") && !txt.contains("old-1") && !txt.contains("wide-"));
    }

    #[test]
    fn sync_mirror_click_finds_a_path_that_continues_after_a_full_row() {
        let (tm, h) = Terminal::spawn_synced_mirror(4, 20, 50);
        let (mut st, mut lb) = (PanelMirrorState::new("n", "p"), LineLogBatch::default());
        (lb.node_id, lb.panel_id, lb.epoch, lb.lines) = ("n".into(), "p".into(), 1, vec!["s0".into()]);
        let _ = st.apply_line_log_batch(&lb);
        let mut sc = ScreenSnapshot::default();
        (sc.node_id, sc.panel_id, sc.epoch, sc.tail_line_no) = ("n".into(), "p".into(), 1, 1);
        (sc.screen_rev, sc.rows, sc.cols) = (1, 4, 20);
        sc.lines = [
            "/home/user/pictures/",
            "synthetic-chart.png",
            "https://example.com/",
            "~/a.png",
        ]
        .map(String::from)
        .to_vec();
        let _ = st.apply_screen_snapshot(&sc);
        assert!(h.apply_mirror_state(&st));

        // The home terminal wrapped the path, and the mirror got two rows without a wrap mark.
        for (row, col) in [(0, 3), (1, 5)] {
            assert_eq!(
                tm.clickable_at_point(row, col).as_deref(),
                Some("/home/user/pictures/synthetic-chart.png"),
                "row {row}"
            );
        }
        // A URL stays a URL, and a path below a full URL row stays a path of its own.
        assert!(
            tm.clickable_at_point(2, 3)
                .is_some_and(|url| url.starts_with("https://example.com/"))
        );
        assert_eq!(tm.clickable_at_point(3, 2).as_deref(), Some("~/a.png"));
    }

    #[test]
    fn rapid_carriage_return_ticker_updates_leave_no_stray_characters_at_cursor() {
        let (src, _src_h) = Terminal::spawn_synced_mirror(10, 48, 256);
        let src_handle = src.sync_handle();
        let (mut mirror, mirror_handle) = Terminal::spawn_synced_mirror(10, 48, 256);
        let mut tracker = GridScrollTracker::default();
        let mut sent = (0u64, 0u64, 0u64);
        let mut state = PanelMirrorState::new("rig-home", "ticker");
        let mut src_parser = ansi::Processor::<ansi::StdSyncHandler>::default();
        let mut prev_rev = mirror.mirror_revision();

        for tick in 1..=85u32 {
            let expected = format!("tick {tick:05}");
            let payload = format!("\r{expected}");
            {
                let mut term = src.term.lock();
                src_parser.advance(&mut *term, payload.as_bytes());
            }
            let (batches, next_line, snap_opt) = src_handle.export_step("rig-home", "ticker", &mut tracker, sent);
            for batch in batches {
                let wire = encode_envelope(&SyncEnvelope {
                    payload: Some(EnvelopePayload::LineLogBatch(batch)),
                })
                .expect("encode batch");
                let EnvelopePayload::LineLogBatch(clean) = decode_and_sanitize_envelope(&wire)
                    .expect("decode batch")
                    .payload
                    .expect("payload")
                else {
                    panic!("expected LineLogBatch");
                };
                let _ = state.apply_line_log_batch(&clean);
            }
            let snap = snap_opt.expect("ticker update must produce screen snapshot");
            let snap_rev = snap.screen_rev;
            let wire = encode_envelope(&SyncEnvelope {
                payload: Some(EnvelopePayload::ScreenSnapshot(snap)),
            })
            .expect("encode snapshot");
            let EnvelopePayload::ScreenSnapshot(clean) = decode_and_sanitize_envelope(&wire)
                .expect("decode snapshot")
                .payload
                .expect("payload")
            else {
                panic!("expected ScreenSnapshot");
            };
            sent = (tracker.epoch, next_line, snap_rev);
            let _ = state.apply_screen_snapshot(&clean);
            assert!(mirror_handle.apply_mirror_state(&state));
            let _ = mirror.process_events();

            let rev = mirror.mirror_revision();
            assert!(rev > prev_rev, "mirror revision must bump on tick {tick}");
            prev_rev = rev;

            assert_eq!(mirror.viewport_text(), vec![expected.clone()]);
            assert_eq!(mirror.full_text_lines(20).0, vec![expected.clone()]);
            let rows = mirror.screen_rows();
            assert_eq!(rows[0].0, expected);
            assert!(rows.iter().skip(1).all(|(line, _)| line.is_empty()));
            let guard = mirror.term.lock();
            assert_eq!(guard.grid().cursor.point.line, Line(0));
            assert_eq!(guard.grid().cursor.point.column, Column(expected.len()));
            assert_eq!(guard.grid()[Line(0)][Column(expected.len())].c, ' ');
        }
    }

    #[test]
    fn home_keyboard_modes_reach_the_mirror_and_leave_it_again() {
        use alacritty_terminal::term::TermMode;

        let (src, _src_h) = Terminal::spawn_synced_mirror(6, 40, 64);
        let src_handle = src.sync_handle();
        let (mirror, mirror_handle) = Terminal::spawn_synced_mirror(6, 40, 64);
        let (mut tracker, mut sent) = (GridScrollTracker::default(), (0u64, 0u64, 0u64));
        let mut state = PanelMirrorState::new("home", "agent");
        let mut step = |bytes: &[u8]| {
            ansi::Processor::<ansi::StdSyncHandler>::default().advance(&mut *src.term.lock(), bytes);
            let (_, next_line, snap) = src_handle.export_step("home", "agent", &mut tracker, sent);
            let snap = snap.expect("a mode change must publish a screen snapshot");
            sent = (tracker.epoch, next_line, snap.screen_rev);
            let wire = encode_envelope(&SyncEnvelope {
                payload: Some(EnvelopePayload::ScreenSnapshot(snap)),
            })
            .expect("encode snapshot");
            let Some(EnvelopePayload::ScreenSnapshot(clean)) =
                decode_and_sanitize_envelope(&wire).expect("decode").payload
            else {
                panic!("expected ScreenSnapshot");
            };
            let _ = state.apply_screen_snapshot(&clean);
            assert!(mirror_handle.apply_mirror_state(&state));
            mirror.mode()
        };
        let carried = TermMode::APP_CURSOR | TermMode::BRACKETED_PASTE | TermMode::KITTY_KEYBOARD_PROTOCOL;

        let on = step(b"prompt> \x1b[>1u\x1b[?2004h\x1b[?1h");
        assert_eq!(
            on & carried,
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::BRACKETED_PASTE | TermMode::APP_CURSOR
        );

        let off = step(b"\x1b[<u\x1b[?2004l\x1b[?1l");
        assert_eq!(off & carried, TermMode::empty());
    }

    #[test]
    fn mirror_history_meter_tracks_source_lines_and_scrollback_limit() {
        let (mut mirror, handle) = Terminal::spawn_synced_mirror(24, 80, 24_000);
        assert_eq!(mirror.scrollback_limit(), 24_000);
        assert_eq!(mirror.history_meter_counts(), (0, 24_000));

        handle.set_remote_history(1, 2_968, 24_000);
        let _ = mirror.process_events();
        assert_eq!(mirror.history_meter_counts(), (2_968, 24_000));

        // Partial catch-up loads only 256 local scrollback lines while live tail is 2_968.
        let mut st = PanelMirrorState::new("n", "scroll");
        let lines: Vec<String> = (2_712..2_968).map(|i| format!("scroll-line-{i:04}")).collect();
        let mut lb = LineLogBatch::default();
        (lb.node_id, lb.panel_id, lb.epoch) = ("n".into(), "scroll".into(), 1);
        (lb.base_line_no, lb.start_line_no, lb.lines) = (2_712, 2_712, lines);
        let _ = st.apply_line_log_batch(&lb);
        let mut sc = ScreenSnapshot::default();
        (sc.node_id, sc.panel_id, sc.epoch, sc.screen_rev) = ("n".into(), "scroll".into(), 1, 1);
        (sc.base_line_no, sc.tail_line_no, sc.rows, sc.cols) = (2_712, 2_968, 24, 80);
        sc.lines = vec!["SCROLL-DONE".into()];
        let _ = st.apply_screen_snapshot(&sc);
        assert!(handle.apply_mirror_state(&st));
        let _ = mirror.process_events();

        // Local grid holds the hydrated 256-line window for paging, while the meter matches the source.
        assert_eq!(mirror.history_size(), 256);
        assert_eq!(mirror.history_meter_counts(), (2_968, 24_000));

        // Additional lines past the panel's scrollback limit clamp to the source limit.
        handle.set_remote_history(1, 50_000, 1_500);
        let _ = mirror.process_events();
        assert_eq!(mirror.scrollback_limit(), 1_500);
        assert_eq!(mirror.history_meter_counts(), (1_500, 1_500));

        // Epoch rollover (e.g. `clear`) resets live meter history to the new epoch's count.
        let mut st2 = PanelMirrorState::new("n", "scroll");
        let mut sc2 = ScreenSnapshot::default();
        (sc2.node_id, sc2.panel_id, sc2.epoch, sc2.screen_rev) = ("n".into(), "scroll".into(), 2, 1);
        (sc2.base_line_no, sc2.tail_line_no, sc2.rows, sc2.cols) = (0, 0, 24, 80);
        sc2.lines = vec!["after-clear".into()];
        let _ = st2.apply_screen_snapshot(&sc2);
        assert!(handle.apply_mirror_state(&st2));
        let _ = mirror.process_events();
        assert_eq!(mirror.history_meter_counts(), (0, 1_500));
    }
}

#[cfg(test)]
mod append_tests;
