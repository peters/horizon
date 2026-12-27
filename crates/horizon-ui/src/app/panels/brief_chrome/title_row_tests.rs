//! The row of the buttons makes the terminal smaller. The program then draws its open menu again.
use std::time::{Duration, Instant};

use horizon_core::{Panel, PanelContent, PanelId, PanelKind, PanelOptions, PanelView, Terminal};

use super::HorizonApp;
use crate::app::test_support::test_app;
use crate::test_egui::DiscardTextures;

pub(super) const MENU: &str = "  Would you like to run the following command?\n\n  Environment: local\n\n  Reason: Sample question\n\n  \
                    $ echo badge\n\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for commands that start with \
                    `echo badge` (p)\n  3. No, and tell Codex what to do differently (esc)\n\n  Press enter to \
                    confirm or esc to cancel";
pub(super) const HISTORY: &str = "› Do the next step.\n\n• Running echo badge\n\n";
pub(super) const CUT_HISTORY: &str = "✔ You approved codex to run echo first this time\n\n\n";
pub(super) const WAITS: &str = "[ ! ] Action Required | Badge";
const TICK: Duration = Duration::from_millis(16);
const PATIENCE: Duration = Duration::from_secs(8);

struct Bench {
    temp: tempfile::TempDir,
    app: HorizonApp,
    ctx: egui::Context,
    id: PanelId,
}

struct Frame {
    prompt: Option<String>,
    has_row: bool,
    repaint: Duration,
}

impl Bench {
    fn empty() -> Self {
        let (temp, app) = test_app();
        Self {
            temp,
            app,
            ctx: egui::Context::default(),
            id: PanelId(133),
        }
    }

    fn new(cols: u16) -> Self {
        let mut bench = Self::empty();
        let workspace = bench.app.board.create_workspace("Studio");
        let terminal = Terminal::new_static(18, cols, 1000, false, b"", false);
        let mut panel = Panel::from_content(bench.id, workspace, PanelKind::Codex, PanelContent::Terminal(terminal));
        panel.set_view(PanelView::Terminal);
        bench.app.board.panels.push(panel);
        let workspace = bench.app.board.workspace_mut(workspace).expect("workspace");
        workspace.add_panel(bench.id);
        bench
    }

    /// The cursor stays above the last rows of the menu.
    fn draw(&self, title: &str, rows: &str) {
        let text = format!("\x1b[2J\x1b[3J\x1b[H\x1b]0;{title}\x07{rows}\x1b[5A").replace('\n', "\r\n");
        let terminal = self
            .app
            .board
            .panel(self.id)
            .expect("panel")
            .terminal()
            .expect("terminal");
        terminal.feed_static_bytes(text.as_bytes());
    }

    fn frame(&mut self) -> Frame {
        let _ = self.app.board.process_output();
        if let Some(panel) = self.app.board.panel_mut(self.id) {
            panel.terminal_title = panel.terminal().expect("terminal").title().to_owned();
        }
        self.app.refresh_attention(&self.ctx);
        let (app, id) = (&mut self.app, self.id);
        let output = self.ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(!app.render_sync_prompt_bar(ui, id, true).interacted);
        });
        let repaint = output.discard_textures().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        std::thread::sleep(TICK);
        Frame {
            prompt: self.app.panel_prompt_state(id).map(|state| state.prompt_id),
            has_row: self.app.panel_prompt_bar_height(id) > 0.0,
            repaint,
        }
    }

    fn frames(&mut self, time: Duration) -> Vec<Frame> {
        let end = Instant::now() + time;
        let mut frames = Vec::new();
        while Instant::now() < end {
            frames.push(self.frame());
        }
        frames
    }

    fn button(&mut self) -> Option<String> {
        let end = Instant::now() + PATIENCE;
        while Instant::now() < end {
            if let Some(prompt) = self.frame().prompt {
                return Some(prompt);
            }
        }
        None
    }

    /// The row of the buttons takes three terminal rows.
    fn shrink(&mut self) {
        let panel = self.app.board.panel_mut(self.id).expect("panel");
        panel.terminal_mut().expect("terminal").resize(15, 113, 8, 16);
    }

    fn row_goes_away(&mut self) {
        let end = Instant::now() + PATIENCE;
        while self.frame().has_row {
            assert!(Instant::now() < end, "the empty row stays without a request");
        }
        assert!(
            self.frames(Duration::from_millis(100))
                .iter()
                .all(|frame| !frame.has_row)
        );
        assert!(
            !self
                .app
                .panel_render_caches
                .brief_galleys
                .screen_rows
                .contains_key(&self.id)
        );
    }
}

#[test]
fn sync_title_permission_row_keeps_its_place_until_a_slow_redraw() {
    let mut bench = Bench::new(113);
    bench.draw(WAITS, &format!("{HISTORY}{MENU}"));
    let first = bench.button().expect("buttons");
    // With the cursor in the first row, no row can leave at the top, so the lower terminal cuts the menu.
    let panel = bench.app.board.panel(bench.id).expect("panel");
    panel.terminal().expect("terminal").feed_static_bytes(b"\x1b[H");
    bench.shrink();
    // Longer than the time that the empty row has after the end of a wait.
    let frames = bench.frames(super::screen_row::SCREEN_ROW_GRACE + Duration::from_millis(200));
    assert!(
        frames.iter().all(|frame| frame.has_row),
        "the size of the terminal changes again"
    );
    let last = frames.last().expect("frame");
    assert!(last.prompt.is_none(), "a cut menu has no buttons");
    assert!(
        last.repaint > Duration::from_secs(1),
        "an empty row draws no frames: {:?}",
        last.repaint
    );

    // The rows above the menu are gone, except an earlier answer.
    bench.draw(WAITS, &format!("{CUT_HISTORY}{MENU}"));
    let second = bench.button().expect("buttons after the redraw");
    assert_ne!(first, second, "a new size gives a new ID");
    let frames = bench.frames(Duration::from_secs(1));
    assert!(
        frames
            .iter()
            .all(|frame| frame.has_row && frame.prompt.as_ref() == Some(&second))
    );
}

#[test]
fn sync_title_permission_row_goes_away_when_the_wait_ends() {
    for title in ["⠋ Badge", "Badge"] {
        let mut bench = Bench::new(113);
        bench.draw(WAITS, &format!("{HISTORY}{MENU}"));
        bench.button().expect("buttons");
        bench.shrink();
        assert!(bench.frame().has_row);
        bench.draw(title, "• Ran echo badge\n  └ badge\n\n› ");
        bench.row_goes_away();
    }
}

#[test]
fn sync_title_permission_row_goes_away_with_its_panel() {
    let mut bench = Bench::new(113);
    bench.draw(WAITS, &format!("{HISTORY}{MENU}"));
    bench.button().expect("buttons");
    bench.shrink();
    assert!(bench.frame().has_row);
    bench.app.board.close_panel(bench.id);
    bench.row_goes_away();

    // The close button of the panel takes the row away without one more frame.
    let mut bench = Bench::new(113);
    bench.draw(WAITS, &format!("{HISTORY}{MENU}"));
    bench.button().expect("buttons");
    bench.app.panel_render_caches.brief_galleys.remove_panel(bench.id);
    assert!(bench.app.panel_render_caches.brief_galleys.screen_rows.is_empty());
}

#[test]
fn sync_title_permission_row_goes_away_when_the_agent_exits() {
    let mut bench = Bench::empty();
    let screen = bench.temp.path().join("screen");
    let gate = bench.temp.path().join("exit");
    let script = bench.temp.path().join("agent.sh");
    let text = format!("\x1b]0;{WAITS}\x07{HISTORY}{MENU}");
    std::fs::write(&screen, text).expect("screen");
    let (shown, wait) = (screen.display(), gate.display());
    let steps = format!("#!/bin/sh\ncat '{shown}'\nwhile [ ! -f '{wait}' ]; do sleep 0.01; done\n");
    std::fs::write(&script, steps).expect("script");
    let workspace = bench.app.board.create_workspace("Studio");
    let options = PanelOptions {
        kind: PanelKind::Codex,
        command: Some("/bin/sh".to_owned()),
        args: vec![script.display().to_string()],
        rows: 30,
        cols: 113,
        ..PanelOptions::default()
    };
    bench.id = bench.app.board.create_panel(options, workspace).expect("panel");
    let panel = bench.app.board.panel_mut(bench.id).expect("panel");
    panel.set_view(PanelView::Terminal);
    bench.button().expect("buttons");
    assert!(bench.frame().has_row);
    // The program leaves its title and its menu on the screen.
    std::fs::write(&gate, b"1").expect("gate");
    bench.row_goes_away();
    let panel = bench.app.board.panel(bench.id).expect("panel");
    assert!(panel.child_exited() && panel.terminal_title == WAITS);
}

#[test]
fn sync_title_permission_without_buttons_reserves_no_row() {
    // The third choice has two rows here, so the menu gives no buttons.
    let mut bench = Bench::new(40);
    bench.draw(WAITS, &format!("{HISTORY}{MENU}"));
    let frames = bench.frames(Duration::from_secs(1));
    assert!(frames.iter().all(|frame| frame.prompt.is_none() && !frame.has_row));
    let panel = bench.app.board.panel(bench.id).expect("panel");
    assert!(bench.app.attention.board().waits_on_title(&panel.local_id));
}
