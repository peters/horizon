//! Pure predictive local echo model for mirrored terminal panels on an away device.
//!
//! Safety-first design:
//! - Starts in [`PredictMode::Hidden`] after Enter, Tab, Escape, any control or
//!   modifier key, paste, cursor move, resize, mismatch, expiry, or focus change.
//! - The first character in [`PredictMode::Hidden`] is tracked but NOT drawn; only
//!   after the real mirror echo confirms that character (cell matches and cursor
//!   moved past it) do subsequent characters on the same line appear as predictions.
//!   This keeps password prompts (`read -s`) and other no-echo input invisible.
//! - Never predicts in the alternate screen, when the cursor is hidden, or when
//!   scrolled back.
//! - Bounded to [`MAX_PREDICTIONS_PER_PANEL`] unconfirmed predictions per panel.

use std::time::{Duration, Instant};

use super::latency::InputLatencySnapshot;

/// Minimum typing echo p50 (or hub RTT when no echo samples exist yet) before
/// local echo predictions are displayed.
pub const PREDICT_LATENCY_THRESHOLD: Duration = Duration::from_millis(40);

/// Lower bound on unconfirmed prediction expiry.
pub const PREDICT_MIN_EXPIRY: Duration = Duration::from_secs(1);

/// Multiplier applied to typing echo p95 when computing prediction expiry.
pub const PREDICT_EXPIRY_P95_MULTIPLIER: u32 = 2;

/// Maximum number of unconfirmed predicted characters retained per panel.
pub const MAX_PREDICTIONS_PER_PANEL: usize = 64;

/// Returns whether current away-device latency is high enough for predictive echo to help.
#[must_use]
pub fn should_show_predictions(input: &InputLatencySnapshot, hub_rtt: Option<Duration>) -> bool {
    if let Some(echo) = input.typing_echo {
        echo.p50 >= PREDICT_LATENCY_THRESHOLD
    } else {
        hub_rtt.is_some_and(|rtt| rtt >= PREDICT_LATENCY_THRESHOLD)
    }
}

/// Computes the maximum age of an unconfirmed prediction: `max(2 * typing_echo.p95, 1 s)`.
#[must_use]
pub fn prediction_expiry(input: &InputLatencySnapshot) -> Duration {
    input.typing_echo.map_or(PREDICT_MIN_EXPIRY, |echo| {
        echo.p95
            .saturating_mul(PREDICT_EXPIRY_P95_MULTIPLIER)
            .max(PREDICT_MIN_EXPIRY)
    })
}

/// One unconfirmed predicted character placed at a grid cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PredictedChar {
    pub row: usize,
    pub col: usize,
    pub ch: char,
    pub created_at: Instant,
}

/// Snapshot of the mirrored terminal grid state observed by [`EchoPredictor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PredictGridState {
    pub revision: u64,
    pub rows: usize,
    pub cols: usize,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub cursor_visible: bool,
    pub alt_screen: bool,
    pub display_offset: usize,
}

/// Visibility mode of [`EchoPredictor`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PredictMode {
    /// Predictions are tracked for confirmation but never drawn.
    #[default]
    Hidden,
    /// At least one prediction on this line was confirmed by the home echo.
    Visible,
}

/// Per-panel state machine for predictive local echo.
#[derive(Clone, Debug, Default)]
pub struct EchoPredictor {
    mode: PredictMode,
    pending: Vec<PredictedChar>,
    last_revision: u64,
    last_cursor_row: usize,
    last_cursor_col: usize,
    last_rows: usize,
    last_cols: usize,
    initialized: bool,
}

impl EchoPredictor {
    #[must_use]
    pub const fn mode(&self) -> PredictMode {
        self.mode
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    #[must_use]
    pub fn pending(&self) -> &[PredictedChar] {
        &self.pending
    }

    /// Returns the predictions that should be drawn on screen right now.
    /// Empty while in [`PredictMode::Hidden`].
    #[must_use]
    pub fn visible_predictions(&self) -> &[PredictedChar] {
        match self.mode {
            PredictMode::Hidden => &[],
            PredictMode::Visible => &self.pending,
        }
    }

    /// Returns how long until the oldest pending prediction expires, if any.
    #[must_use]
    pub fn next_expiry_delay(&self, now: Instant, max_age: Duration) -> Option<Duration> {
        let oldest = self.pending.first()?;
        let elapsed = now.saturating_duration_since(oldest.created_at);
        Some(max_age.saturating_sub(elapsed))
    }

    /// Drops all predictions and returns to [`PredictMode::Hidden`].
    pub fn reset_hidden(&mut self) {
        self.pending.clear();
        self.mode = PredictMode::Hidden;
    }

    /// Records printable UTF-8 text typed by the user at the current cursor.
    pub fn on_text(&mut self, text: &str, grid: PredictGridState, now: Instant) {
        if text.is_empty() {
            return;
        }
        if !can_predict_in_grid(grid) {
            self.reset_hidden();
            self.record_grid_state(grid);
            return;
        }
        if !self.initialized {
            self.record_grid_state(grid);
        }
        if !text.chars().all(is_predictable_char) {
            self.reset_hidden();
            return;
        }
        for ch in text.chars() {
            if self.pending.len() >= MAX_PREDICTIONS_PER_PANEL {
                break;
            }
            let (row, col) = match self.pending.last() {
                Some(last) => (last.row, last.col.saturating_add(1)),
                None => (grid.cursor_row, grid.cursor_col),
            };
            if row >= grid.rows || col >= grid.cols {
                break;
            }
            self.pending.push(PredictedChar {
                row,
                col,
                ch,
                created_at: now,
            });
        }
    }

    /// Handles a plain Backspace key: pops the last unconfirmed prediction, or
    /// resets to [`PredictMode::Hidden`] when no unconfirmed prediction remains.
    pub fn on_backspace(&mut self, grid: PredictGridState) {
        if !can_predict_in_grid(grid) {
            self.reset_hidden();
            self.record_grid_state(grid);
            return;
        }
        if self.pending.pop().is_none() {
            self.reset_hidden();
        }
    }

    /// Reconciles pending predictions against the latest mirror grid state and
    /// drops expired predictions.
    pub fn reconcile<F>(&mut self, grid: PredictGridState, now: Instant, max_age: Duration, mut cell_at: F)
    where
        F: FnMut(usize, usize) -> Option<char>,
    {
        if !can_predict_in_grid(grid) {
            self.reset_hidden();
            self.record_grid_state(grid);
            return;
        }
        if !self.initialized {
            self.record_grid_state(grid);
            return;
        }
        if grid.rows != self.last_rows || grid.cols != self.last_cols {
            self.reset_hidden();
            self.record_grid_state(grid);
            return;
        }

        if grid.revision != self.last_revision {
            self.reconcile_mirror_revision(grid, &mut cell_at);
        }

        if self
            .pending
            .first()
            .is_some_and(|oldest| now.saturating_duration_since(oldest.created_at) >= max_age)
        {
            self.reset_hidden();
        }

        self.record_grid_state(grid);
    }

    fn reconcile_mirror_revision<F>(&mut self, grid: PredictGridState, cell_at: &mut F)
    where
        F: FnMut(usize, usize) -> Option<char>,
    {
        if grid.cursor_row != self.last_cursor_row {
            self.reset_hidden();
            return;
        }

        if self.pending.is_empty() {
            if grid.cursor_col != self.last_cursor_col {
                self.mode = PredictMode::Hidden;
            }
            return;
        }

        let mut confirmed = 0usize;
        for pred in &self.pending {
            if pred.row != grid.cursor_row || grid.cursor_col < pred.col {
                self.reset_hidden();
                return;
            }
            let actual = cell_at(pred.row, pred.col);
            if grid.cursor_col > pred.col {
                if actual == Some(pred.ch) {
                    confirmed += 1;
                } else {
                    self.reset_hidden();
                    return;
                }
            } else {
                // Cursor is still at `pred.col`: prediction has not echoed yet unless
                // the cell already holds an unexpected non-space character.
                if let Some(ch) = actual
                    && ch != ' '
                    && ch != pred.ch
                {
                    self.reset_hidden();
                    return;
                }
                break;
            }
        }

        if confirmed > 0 {
            self.pending.drain(..confirmed);
            self.mode = PredictMode::Visible;
        }
    }

    fn record_grid_state(&mut self, grid: PredictGridState) {
        self.last_revision = grid.revision;
        self.last_cursor_row = grid.cursor_row;
        self.last_cursor_col = grid.cursor_col;
        self.last_rows = grid.rows;
        self.last_cols = grid.cols;
        self.initialized = true;
    }
}

const fn can_predict_in_grid(grid: PredictGridState) -> bool {
    !grid.alt_screen && grid.cursor_visible && grid.display_offset == 0 && grid.rows > 0 && grid.cols > 0
}

fn is_predictable_char(ch: char) -> bool {
    if ch.is_control() {
        return false;
    }
    if ch.is_ascii() {
        return true;
    }
    // Exclude combining/zero-width marks and double-width East Asian/emoji ranges
    // so predicted column offsets always advance by exactly one cell.
    !matches!(
        ch,
        '\u{0300}'..='\u{036F}'
            | '\u{1100}'..='\u{115F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{2329}'..='\u{232A}'
            | '\u{2E80}'..='\u{A4CF}'
            | '\u{AC00}'..='\u{D7A3}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FE00}'..='\u{FE6F}'
            | '\u{FEFF}'
            | '\u{FF00}'..='\u{FF60}'
            | '\u{FFE0}'..='\u{FFE6}'
            | '\u{1F000}'..='\u{10FFFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::LatencyPercentiles;

    struct FakeGrid {
        rows: usize,
        cols: usize,
        cells: Vec<char>,
        cursor_row: usize,
        cursor_col: usize,
        cursor_visible: bool,
        alt_screen: bool,
        display_offset: usize,
        revision: u64,
    }

    impl FakeGrid {
        fn new(rows: usize, cols: usize) -> Self {
            Self {
                rows,
                cols,
                cells: vec![' '; rows * cols],
                cursor_row: 0,
                cursor_col: 0,
                cursor_visible: true,
                alt_screen: false,
                display_offset: 0,
                revision: 1,
            }
        }

        fn state(&self) -> PredictGridState {
            PredictGridState {
                revision: self.revision,
                rows: self.rows,
                cols: self.cols,
                cursor_row: self.cursor_row,
                cursor_col: self.cursor_col,
                cursor_visible: self.cursor_visible,
                alt_screen: self.alt_screen,
                display_offset: self.display_offset,
            }
        }

        fn cell(&self, row: usize, col: usize) -> Option<char> {
            (row < self.rows && col < self.cols).then(|| self.cells[row * self.cols + col])
        }

        fn echo_char(&mut self, ch: char) {
            if self.cursor_row < self.rows && self.cursor_col < self.cols {
                self.cells[self.cursor_row * self.cols + self.cursor_col] = ch;
                self.cursor_col += 1;
                self.revision += 1;
            }
        }
    }

    #[test]
    fn hidden_first_key_then_drawn_keys_after_confirm() {
        let mut grid = FakeGrid::new(10, 40);
        grid.cursor_col = 2;
        let mut pred = EchoPredictor::default();
        let t0 = Instant::now();
        let expiry = Duration::from_secs(1);

        pred.reconcile(grid.state(), t0, expiry, |r, c| grid.cell(r, c));
        assert_eq!(pred.mode(), PredictMode::Hidden);

        // First key is predicted but hidden until the home confirms it.
        pred.on_text("h", grid.state(), t0);
        assert_eq!(pred.pending().len(), 1);
        assert!(pred.visible_predictions().is_empty());

        // Second key typed before first confirms is still hidden.
        pred.on_text("i", grid.state(), t0 + Duration::from_millis(20));
        assert_eq!(pred.pending().len(), 2);
        assert!(pred.visible_predictions().is_empty());

        // Home echoes 'h': 'h' confirms, mode becomes Visible, 'i' is now visible!
        grid.echo_char('h');
        pred.reconcile(grid.state(), t0 + Duration::from_millis(150), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert_eq!(pred.mode(), PredictMode::Visible);
        assert_eq!(pred.visible_predictions().len(), 1);
        assert_eq!(pred.visible_predictions()[0].ch, 'i');
        assert_eq!(pred.visible_predictions()[0].col, 3);

        // Typing '!' now appears immediately.
        pred.on_text("!", grid.state(), t0 + Duration::from_millis(160));
        assert_eq!(pred.visible_predictions().len(), 2);
        assert_eq!(pred.visible_predictions()[1].ch, '!');
        assert_eq!(pred.visible_predictions()[1].col, 4);

        // Home echoes 'i' and '!': overlay clears, stays Visible for the same line.
        grid.echo_char('i');
        grid.echo_char('!');
        pred.reconcile(grid.state(), t0 + Duration::from_millis(300), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert!(pred.visible_predictions().is_empty());
        assert_eq!(pred.mode(), PredictMode::Visible);
    }

    #[test]
    fn password_no_echo_input_never_draws() {
        let mut grid = FakeGrid::new(10, 40);
        grid.cursor_col = 10;
        let mut pred = EchoPredictor::default();
        let t0 = Instant::now();
        let expiry = Duration::from_secs(1);

        pred.reconcile(grid.state(), t0, expiry, |r, c| grid.cell(r, c));
        for (i, ch) in "secret".chars().enumerate() {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            pred.on_text(s, grid.state(), t0 + Duration::from_millis(i as u64 * 30));
            assert!(pred.visible_predictions().is_empty());
        }

        // Home sends a snapshot with no echo (cursor unchanged, cells still space).
        grid.revision += 1;
        pred.reconcile(grid.state(), t0 + Duration::from_millis(250), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert_eq!(pred.mode(), PredictMode::Hidden);
        assert!(pred.visible_predictions().is_empty());

        // After expiry, pending predictions drop and mode remains Hidden.
        pred.reconcile(grid.state(), t0 + Duration::from_secs(2), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert!(pred.is_empty());
        assert_eq!(pred.mode(), PredictMode::Hidden);
    }

    #[test]
    fn mismatch_and_cursor_row_change_drop_all_and_return_to_hidden() {
        let mut grid = FakeGrid::new(10, 40);
        let mut pred = EchoPredictor::default();
        let t0 = Instant::now();
        let expiry = Duration::from_secs(1);

        pred.reconcile(grid.state(), t0, expiry, |r, c| grid.cell(r, c));
        pred.on_text("a", grid.state(), t0);
        grid.echo_char('a');
        pred.reconcile(grid.state(), t0 + Duration::from_millis(100), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert_eq!(pred.mode(), PredictMode::Visible);

        // Predict "bc", but home echoes 'X' instead of 'b'.
        pred.on_text("bc", grid.state(), t0 + Duration::from_millis(110));
        assert_eq!(pred.visible_predictions().len(), 2);
        grid.echo_char('X');
        pred.reconcile(grid.state(), t0 + Duration::from_millis(200), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert!(pred.is_empty());
        assert_eq!(pred.mode(), PredictMode::Hidden);

        // Confirm again, then change cursor row -> drops all and returns to Hidden.
        pred.on_text("d", grid.state(), t0 + Duration::from_millis(210));
        grid.echo_char('d');
        pred.reconcile(grid.state(), t0 + Duration::from_millis(300), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert_eq!(pred.mode(), PredictMode::Visible);
        pred.on_text("e", grid.state(), t0 + Duration::from_millis(310));
        assert_eq!(pred.visible_predictions().len(), 1);
        grid.cursor_row = 1;
        grid.revision += 1;
        pred.reconcile(grid.state(), t0 + Duration::from_millis(400), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert!(pred.is_empty());
        assert_eq!(pred.mode(), PredictMode::Hidden);
    }

    #[test]
    fn expiry_drops_predictions_and_returns_to_hidden() {
        let mut grid = FakeGrid::new(10, 40);
        let mut pred = EchoPredictor::default();
        let t0 = Instant::now();
        let expiry = Duration::from_millis(1200);

        pred.reconcile(grid.state(), t0, expiry, |r, c| grid.cell(r, c));
        pred.on_text("a", grid.state(), t0);
        grid.echo_char('a');
        pred.reconcile(grid.state(), t0 + Duration::from_millis(100), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert_eq!(pred.mode(), PredictMode::Visible);

        pred.on_text("b", grid.state(), t0 + Duration::from_millis(200));
        assert_eq!(pred.visible_predictions().len(), 1);

        // Just before expiry: still visible.
        pred.reconcile(grid.state(), t0 + Duration::from_millis(1399), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert_eq!(pred.visible_predictions().len(), 1);

        // At expiry: dropped and mode returns to Hidden.
        pred.reconcile(grid.state(), t0 + Duration::from_millis(1400), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert!(pred.is_empty());
        assert_eq!(pred.mode(), PredictMode::Hidden);
    }

    #[test]
    fn backspace_pops_unconfirmed_prediction_and_resets_when_empty() {
        let mut grid = FakeGrid::new(10, 40);
        let mut pred = EchoPredictor::default();
        let t0 = Instant::now();
        let expiry = Duration::from_secs(1);

        pred.reconcile(grid.state(), t0, expiry, |r, c| grid.cell(r, c));
        pred.on_text("a", grid.state(), t0);
        grid.echo_char('a');
        pred.reconcile(grid.state(), t0 + Duration::from_millis(100), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert_eq!(pred.mode(), PredictMode::Visible);

        pred.on_text("bc", grid.state(), t0 + Duration::from_millis(110));
        assert_eq!(pred.visible_predictions().len(), 2);

        pred.on_backspace(grid.state());
        assert_eq!(pred.visible_predictions().len(), 1);
        assert_eq!(pred.visible_predictions()[0].ch, 'b');

        pred.on_backspace(grid.state());
        assert!(pred.visible_predictions().is_empty());
        assert_eq!(pred.mode(), PredictMode::Visible);

        // Backspace over already-confirmed text resets to Hidden.
        pred.on_backspace(grid.state());
        assert_eq!(pred.mode(), PredictMode::Hidden);
    }

    #[test]
    fn alt_screen_and_hidden_cursor_give_no_predictions() {
        let mut grid = FakeGrid::new(10, 40);
        let mut pred = EchoPredictor::default();
        let t0 = Instant::now();
        let expiry = Duration::from_secs(1);

        pred.reconcile(grid.state(), t0, expiry, |r, c| grid.cell(r, c));
        pred.on_text("a", grid.state(), t0);
        grid.echo_char('a');
        pred.reconcile(grid.state(), t0 + Duration::from_millis(50), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert_eq!(pred.mode(), PredictMode::Visible);

        // Entering alternate screen clears predictions and refuses new ones.
        grid.alt_screen = true;
        grid.revision += 1;
        pred.reconcile(grid.state(), t0 + Duration::from_millis(60), expiry, |r, c| {
            grid.cell(r, c)
        });
        assert_eq!(pred.mode(), PredictMode::Hidden);
        pred.on_text("b", grid.state(), t0 + Duration::from_millis(70));
        assert!(pred.is_empty());

        // Hidden cursor also refuses predictions.
        grid.alt_screen = false;
        grid.cursor_visible = false;
        grid.revision += 1;
        pred.reconcile(grid.state(), t0 + Duration::from_millis(80), expiry, |r, c| {
            grid.cell(r, c)
        });
        pred.on_text("c", grid.state(), t0 + Duration::from_millis(90));
        assert!(pred.is_empty());
    }

    #[test]
    fn latency_threshold_and_expiry_rules() {
        let empty = InputLatencySnapshot::default();
        assert!(!should_show_predictions(&empty, None));
        assert!(!should_show_predictions(&empty, Some(Duration::from_millis(39))));
        assert!(should_show_predictions(&empty, Some(Duration::from_millis(40))));
        assert_eq!(prediction_expiry(&empty), PREDICT_MIN_EXPIRY);

        let low_echo = InputLatencySnapshot {
            typing_echo: Some(LatencyPercentiles {
                p50: Duration::from_millis(25),
                p95: Duration::from_millis(35),
                max: Duration::from_millis(50),
                count: 5,
            }),
            ..InputLatencySnapshot::default()
        };
        // Low typing echo p50 suppresses predictions even if hub RTT was higher.
        assert!(!should_show_predictions(&low_echo, Some(Duration::from_millis(120))));
        assert_eq!(prediction_expiry(&low_echo), Duration::from_secs(1));

        let high_echo = InputLatencySnapshot {
            typing_echo: Some(LatencyPercentiles {
                p50: Duration::from_millis(160),
                p95: Duration::from_millis(700),
                max: Duration::from_millis(900),
                count: 10,
            }),
            ..InputLatencySnapshot::default()
        };
        assert!(should_show_predictions(&high_echo, Some(Duration::from_millis(5))));
        assert_eq!(prediction_expiry(&high_echo), Duration::from_millis(1400));
    }

    #[test]
    fn pending_list_is_bounded_and_control_bytes_reset() {
        let grid = FakeGrid::new(10, 120);
        let mut pred = EchoPredictor::default();
        let t0 = Instant::now();

        let long = "x".repeat(MAX_PREDICTIONS_PER_PANEL + 20);
        pred.on_text(&long, grid.state(), t0);
        assert_eq!(pred.pending().len(), MAX_PREDICTIONS_PER_PANEL);

        pred.on_text("\r", grid.state(), t0 + Duration::from_millis(10));
        assert!(pred.is_empty());
        assert_eq!(pred.mode(), PredictMode::Hidden);
    }
}
