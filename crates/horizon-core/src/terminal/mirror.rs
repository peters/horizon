use std::io::Write as _;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, mpsc};

use alacritty_terminal::grid::{Dimensions as _, Scroll};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{self, Term};
use alacritty_terminal::vte::ansi;
use horizon_sync_protocol::{MAX_SYNC_SCROLLBACK_LINES, MAX_TERMINAL_COLS, MAX_TERMINAL_ROWS, PanelMirrorState};

use super::{OutputWakeState, PendingClipboard, RuntimeTitle, Terminal, TerminalDimensions, TerminalEventProxy};

const MODE_RESET: &[u8] =
    b"\x1b[?1l\x1b>\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\x1b[?1049l\x1b[0m\x1b[?7l";

type TermArc = Arc<FairMutex<Term<TerminalEventProxy>>>;
type WakeArc = Arc<OutputWakeState>;
type MirrorStamp = ([u64; 5], u16, u16);
type MirrorMeta = (u16, u16, bool, bool);
type SinkLock = Mutex<Option<SyncMirrorInputSink>>;
pub type SyncMirrorInputSink = Arc<dyn Fn(&[u8]) + Send + Sync>;
pub(crate) struct SyncMirrorShared(TermArc, WakeArc, Mutex<MirrorStamp>, Mutex<MirrorMeta>, SinkLock);
pub(crate) type WeakMirrorHandle = Weak<SyncMirrorShared>;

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

    #[must_use]
    pub fn apply_mirror_state(&self, state: &PanelMirrorState) -> bool {
        let mut applied = lock_unpoison(&self.0.2);
        let m0 = *lock_unpoison(&self.0.3);
        let (r_in, c_in) = state
            .screen()
            .map_or((u32::from(m0.0), u32::from(m0.1)), |s| (s.rows, s.cols));
        let (rows, cols) = (
            clamp_dim(r_in, 1, MAX_TERMINAL_ROWS, 24),
            clamp_dim(c_in, 2, MAX_TERMINAL_COLS, 80),
        );
        let (ep, base, tail) = (state.epoch(), state.base_line_no(), state.tail_line_no());
        let sb_len = state.scrollback().len() as u64;
        let next: MirrorStamp = ([ep, base, tail, sb_len, state.known_screen_rev()], rows, cols);
        if *applied == next {
            return false;
        }
        let prev = *applied;
        let screen_only = prev.0[0] > 0 && (&prev.0[..4], prev.1, prev.2) == (&next.0[..4], rows, cols);
        let vt_bytes = build_mirror_vt_bytes(state, rows, cols, screen_only);
        {
            let mut term = self.0.0.lock();
            let prev_off = term.grid().display_offset();
            if term.grid().screen_lines() != usize::from(rows) || term.grid().columns() != usize::from(cols) {
                term.resize(TerminalDimensions::new(rows, cols));
            }
            ansi::Processor::<ansi::StdSyncHandler>::default().advance(&mut *term, &vt_bytes);
            if prev.0[0] > 0 && prev.0[0] == next.0[0] && prev_off > 0 {
                let added = usize::try_from(next.0[2].saturating_sub(prev.0[2])).unwrap_or(0);
                let target = prev_off.saturating_add(added).min(term.grid().history_size());
                let cur_i = i32::try_from(term.grid().display_offset()).unwrap_or(0);
                let delta = i32::try_from(target).unwrap_or(0).saturating_sub(cur_i);
                if delta != 0 {
                    term.scroll_display(Scroll::Delta(delta));
                }
            }
        }
        *applied = next;
        let mut m = lock_unpoison(&self.0.3);
        (m.0, m.1, m.3) = (rows, cols, true);
        drop(m);
        self.0.1.wake_on_event();
        true
    }

    pub fn set_exited(&self, exited: bool) {
        let mut m = lock_unpoison(&self.0.3);
        if std::mem::replace(&mut m.2, exited) != exited {
            m.3 = true;
            drop(m);
            self.0.1.wake_on_event();
        }
    }

    pub fn set_input_sink(&self, sink: Option<SyncMirrorInputSink>) {
        *lock_unpoison(&self.0.4) = sink;
    }

    pub(super) fn forward_input(&self, bytes: &[u8]) {
        if let Some(cb) = (!bytes.is_empty()).then(|| lock_unpoison(&self.0.4).clone()).flatten() {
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
            ..term::Config::default()
        };
        let (event_tx, event_rx) = mpsc::channel();
        let output_wake = Arc::new(OutputWakeState::default());
        let dims = TerminalDimensions::new(rows, cols);
        let proxy = TerminalEventProxy::exit_only(event_tx, Arc::clone(&output_wake));
        let term = Arc::new(FairMutex::new(Term::new(cfg, &dims, proxy)));
        let (st, meta) = (Mutex::new(([0; 5], 0, 0)), Mutex::new((rows, cols, false, false)));
        let sh = SyncMirrorShared(Arc::clone(&term), Arc::clone(&output_wake), st, meta, Mutex::new(None));
        let handle = SyncMirrorHandle(Arc::new(sh));
        let terminal = Self {
            work_continuation: crate::agent_work::WorkContinuation::default(),
            shutdown_complete: Arc::new(AtomicBool::new(true)),
            work_owner: None,
            output_wake,
            term,
            event_sender: None,
            sync_mirror: Some(handle.clone()),
            event_rx,
            event_loop_handle: None,
            child_pid: None,
            #[cfg(target_os = "linux")]
            child_start_time: None,
            rows,
            cols,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit,
            title: RuntimeTitle::default(),
            pending_clipboard: PendingClipboard::default(),
            pending_pty_resize: None,
            pty_resized: false,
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

    pub(super) fn sync_mirror_events(&mut self) -> bool {
        let Some(mirror) = &self.sync_mirror else { return false };
        let mut m = lock_unpoison(&mirror.0.3);
        (self.rows, self.cols, self.child_exited) = (m.0, m.1, m.2);
        std::mem::take(&mut m.3)
    }
}

fn clamp_dim(val: u32, min: u32, max: u32, fallback: u16) -> u16 {
    u16::try_from(val.clamp(min, max)).unwrap_or(fallback)
}

fn build_mirror_vt_bytes(state: &PanelMirrorState, rows: u16, cols: u16, screen_only: bool) -> Vec<u8> {
    let sb = state.scrollback();
    let extra = if screen_only { 0 } else { sb.len().saturating_mul(48) };
    let mut buf = Vec::with_capacity(extra.saturating_add(1_024).min(524_288));
    buf.extend_from_slice(MODE_RESET);
    let clrs = [b"\x1b[H\x1b[J\x1b[3J".as_slice(), b"\x1b[H\x1b[J"];
    buf.extend_from_slice(clrs[usize::from(screen_only)]);
    if !screen_only && !sb.is_empty() {
        for (i, line) in sb.iter().enumerate() {
            buf.extend_from_slice(if i > 0 { b"\x1b[0m\r\n" } else { b"" });
            buf.extend_from_slice(line.as_bytes());
        }
        (0..rows).for_each(|_| buf.extend_from_slice(b"\x1b[0m\r\n"));
    }
    if let Some(scr) = state.screen() {
        for (r, l) in scr.lines.iter().take(usize::from(rows)).enumerate() {
            if !l.is_empty() {
                let _ = write!(buf, "\x1b[{};1H{l}\x1b[0m", r + 1);
            }
        }
        let cr = scr.cursor_row.min(u32::from(rows).saturating_sub(1)) + 1;
        let cc = scr.cursor_col.min(u32::from(cols).saturating_sub(1)) + 1;
        let vis = if scr.cursor_visible { 'h' } else { 'l' };
        let _ = write!(buf, "\x1b[{cr};{cc}H\x1b[?7h\x1b[?25{vis}");
    } else {
        buf.extend_from_slice(b"\x1b[H\x1b[?7h\x1b[?25h");
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_sync_protocol::{LineLogBatch, ScreenSnapshot};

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
}
