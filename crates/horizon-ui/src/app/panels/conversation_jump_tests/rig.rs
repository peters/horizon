//! A full `HorizonApp` with one synthetic agent panel, and the per-frame record
//! of what a person sees in its Conversation view.
//!
//! The record follows the text on the screen, not the block identities: an agent
//! that draws its transcript again gives each block a new identity, and the
//! person still reads the same row.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::epaint::Shape;
use egui::{Event, FullOutput, Modifiers, MouseWheelUnit, Pos2, Rangef, Rect, TouchPhase, Vec2};
use horizon_core::{
    CanvasViewState, ConversationPtyWidthMode, ConversationTextSize, Panel, PanelContent, PanelId, PanelKind,
    PanelView, RuntimeState, StartupDecision, Terminal,
};

use super::super::super::HorizonApp;
use super::super::super::bootstrap::configure_fonts;
use super::super::super::test_support::{
    fixture_config, isolate_startup_background_workers, raw_input, run_app_frame_with_input,
    settle_startup_background_work, test_app_with_config_and_startup,
};
use crate::conversation_view::{ConversationView, PlaceFit};

const PANEL: PanelId = PanelId(1);
const WORKSPACE: &str = "tide-pool";
const PANEL_HEIGHT: f32 = 760.0;
const HIGH_PANEL_HEIGHT: f32 = 1_800.0;
const FRAME_TIME: f64 = 1.0 / 60.0;
/// The read clock is ahead of the clock of the computer, so only the rig ends
/// the pause between two reads.
const READ_CLOCK_LEAD: Duration = Duration::from_secs(3_600);
const SETTLE_LIMIT: Duration = Duration::from_secs(20);
/// Frames of the terminal, which does not change the conversation.
pub(super) const TERMINAL_FRAMES: usize = 8;
/// Time from the last turn of the wheel until the person reads.
const WHEEL_SECONDS: f64 = 40.0 * FRAME_TIME;
/// Frames of the hold of a removed row and of the move after it.
const HOLD_FRAMES: usize = 28;
/// Frames without a change after which the view is at rest.
const QUIET_FRAMES: usize = 4;

/// One panel size and text size of the matrix.
#[derive(Clone, Copy, Debug)]
pub(super) struct Setup {
    pub(super) width: f32,
    pub(super) text_percent: u16,
}

/// What one frame showed.
#[derive(Clone, Debug)]
pub(super) struct Sample {
    /// Rows of text that occur one time in the transcript, with the screen y of
    /// their top edge, from top to bottom.
    pub(super) rows: Vec<(String, f32)>,
    pub(super) following: bool,
    pub(super) offset: f32,
    pub(super) viewport: Rect,
    /// Width of the reading column.
    pub(super) column: f32,
    /// The view removes the free space below the end in one eased move.
    pub(super) closing_space: bool,
    /// Upper edge of the composer or the card, from the top of the panel.
    pub(super) composer_top: f32,
    pub(super) revision: u64,
    pub(super) generation: u64,
}

impl Sample {
    /// The place in the content that is at the lower edge of the viewport.
    fn end(&self) -> f32 {
        self.offset + self.viewport.height()
    }
}

/// One movement of the text that no input asked for.
#[derive(Clone, Debug)]
pub(super) struct Jump {
    pub(super) frame: usize,
    pub(super) kind: JumpKind,
    pub(super) size: f32,
    pub(super) row: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JumpKind {
    /// The first row that both frames show moved while the person reads higher up.
    Anchor,
    /// No row of the last frame is on the screen.
    Lost,
    /// The view left or reached the end by itself.
    Follow,
    /// The text went down while the view follows the end.
    Reverse,
}

pub(super) struct Rig {
    _temp: tempfile::TempDir,
    ctx: egui::Context,
    pub(super) app: HorizonApp,
    clock: f64,
    frame_time: f64,
    /// Time of the last read of the terminal text, see [`Rig::read_terminal`].
    read_clock: Instant,
    screen: [f32; 2],
    focused: bool,
    frame_index: usize,
    last: Option<Sample>,
    pub(super) jumps: Vec<Jump>,
    /// Changes of the column width that no change of the panel width asked for.
    pub(super) column_changes: Vec<f32>,
    /// Movements of the text while the view removes the free space below the end.
    pub(super) closing_moves: Vec<f32>,
    pub(super) trace: bool,
}

impl Rig {
    pub(super) fn new(kind: PanelKind, shape: Setup, payload: &[u8]) -> Self {
        Self::with_files(kind, shape, payload, &[])
    }

    /// A panel whose agent runs in a directory that holds `files`.
    pub(super) fn with_files(kind: PanelKind, shape: Setup, payload: &[u8], files: &[(&str, Vec<u8>)]) -> Self {
        let mut rig = Self::build(kind, shape, PANEL_HEIGHT, payload, files);
        rig.settle_unrecorded();
        rig.last = None;
        rig
    }

    /// A high panel that the rig records from the first frame.
    pub(super) fn high(kind: PanelKind, shape: Setup, payload: &[u8]) -> Self {
        let mut rig = Self::build(kind, shape, HIGH_PANEL_HEIGHT, payload, &[]);
        rig.run_to_rest();
        rig
    }

    /// An empty terminal of `size` rows and columns that a recording fills.
    pub(super) fn recorded(kind: PanelKind, shape: Setup, size: (u16, u16)) -> Self {
        let terminal = Terminal::new_static(size.0, size.1, 6_000, false, b"", false);
        Self::with_terminal(kind, shape, PANEL_HEIGHT, terminal, &[])
    }

    fn build(kind: PanelKind, shape: Setup, height: f32, payload: &[u8], files: &[(&str, Vec<u8>)]) -> Self {
        let terminal = Terminal::new_static(36, 120, 6_000, false, payload, false);
        Self::with_terminal(kind, shape, height, terminal, files)
    }

    fn with_terminal(
        kind: PanelKind,
        shape: Setup,
        height: f32,
        terminal: Terminal,
        files: &[(&str, Vec<u8>)],
    ) -> Self {
        let mut cfg = fixture_config();
        cfg.features.conversation_view = true;
        cfg.features.conversation_pty_width = ConversationPtyWidthMode::Fixed;
        let (temp, ctx, mut app) = test_app_with_config_and_startup(
            &cfg,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState::default()),
            },
        );
        ctx.set_fonts(configure_fonts());
        isolate_startup_background_workers(&mut app);
        app.sidebar_visible = false;
        app.canvas_view = CanvasViewState::default();
        let ws = app.board.create_workspace(WORKSPACE);
        let mut panel = Panel::from_content(PANEL, ws, kind, PanelContent::Terminal(terminal));
        if !files.is_empty() {
            let directory = temp.path().join("tide-files");
            std::fs::create_dir_all(&directory).expect("create the directory");
            for (name, bytes) in files {
                std::fs::write(directory.join(name), bytes).expect("write a file");
            }
            panel.launch_cwd = Some(directory);
        }
        panel.layout.position = [30.0, 30.0];
        panel.layout.size = [shape.width, height];
        let _ = panel.set_conversation_text_size(ConversationTextSize::from_percent(shape.text_percent));
        app.board.panels.push(panel);
        app.board.workspace_mut(ws).expect("workspace").add_panel(PANEL);
        app.board.focus(PANEL);
        Self {
            _temp: temp,
            ctx,
            app,
            clock: 1.0,
            frame_time: FRAME_TIME,
            read_clock: Instant::now() + READ_CLOCK_LEAD,
            screen: [shape.width + 260.0, height.mul_add(2.0, 40.0)],
            focused: true,
            frame_index: 0,
            last: None,
            jumps: Vec::new(),
            column_changes: Vec::new(),
            closing_moves: Vec::new(),
            trace: std::env::var_os("HORIZON_JUMP_TRACE").is_some(),
        }
    }

    pub(super) fn panel(&self) -> &Panel {
        self.app.board.panel(PANEL).expect("panel")
    }

    pub(super) fn panel_mut(&mut self) -> &mut Panel {
        self.app.board.panel_mut(PANEL).expect("panel")
    }

    pub(super) fn view(&self) -> &ConversationView {
        self.app
            .panel_render_caches
            .conversation_views
            .get(&PANEL)
            .expect("view")
    }

    pub(super) fn view_mut(&mut self) -> &mut ConversationView {
        self.app
            .panel_render_caches
            .conversation_views
            .get_mut(&PANEL)
            .expect("view")
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.clock += self.frame_time;
        let mut input = raw_input(self.screen, None);
        input.time = Some(self.clock);
        input.focused = self.focused;
        input.events = events;
        self.frame_index += 1;
        self.read_terminal();
        run_app_frame_with_input(&self.ctx, &mut self.app, input)
    }

    /// Read the changed terminal text when the pause after the last read is
    /// over. The pause is a number of frames, as on a screen, and not a time of
    /// the test computer. The first frame after a write always shows the old text.
    fn read_terminal(&mut self) {
        let passed = if self.frame_time > 0.0 {
            self.frame_time
        } else {
            FRAME_TIME
        };
        self.read_clock += Duration::from_secs_f64(passed);
        let Some(panel) = self.app.board.panel_mut(PANEL) else {
            return;
        };
        let waits = panel.conversation().next_rebuild_delay(self.read_clock).is_some();
        if waits && panel.effective_view(true) == PanelView::Conversation {
            panel.update_conversation_at(&self.app.conversation_worker, true, true, self.read_clock);
        }
    }

    /// Let the reader thread and the picture thread finish what the last frame
    /// asked for. The next frame then shows it.
    fn wait_for_workers(&self) {
        let _ = self.app.conversation_worker.wait_until_idle(SETTLE_LIMIT);
        let _ = self.app.conversation_image_worker.wait_until_idle(SETTLE_LIMIT);
    }

    pub(super) fn feed(&mut self, bytes: &str) {
        self.feed_raw(bytes.as_bytes());
    }

    pub(super) fn feed_raw(&mut self, bytes: &[u8]) {
        self.panel_mut()
            .terminal_mut()
            .expect("terminal")
            .feed_static_bytes(bytes);
    }

    /// Show and record one frame, `seconds` after the last one. The terminal
    /// keeps the size of the recording, for which the agent wrote its lines.
    pub(super) fn step_recorded(&mut self, seconds: f64, size: (u16, u16)) {
        self.app.sync.test_keep_terminal_size(PANEL, size.0, size.1);
        self.frame_time = seconds;
        self.step(Vec::new());
        self.frame_time = FRAME_TIME;
        let terminal = self.panel().terminal().expect("terminal");
        assert_eq!((terminal.rows(), terminal.cols()), size, "the panel changed the size");
    }

    /// The view shows the last document while the agent draws again.
    pub(super) fn holds_document(&self) -> bool {
        self.app
            .panel_render_caches
            .conversation_views
            .get(&PANEL)
            .is_some_and(|view| view.place_hold.held().is_some())
    }

    /// Distance that a person can scroll up from the end.
    pub(super) fn room_above(&self) -> f32 {
        self.last.as_ref().map_or(0.0, |sample| sample.offset)
    }

    /// Write `bytes`, then show and record frames until the view is at rest.
    pub(super) fn write(&mut self, bytes: &str) {
        self.feed(bytes);
        self.run_to_rest();
    }

    /// Write one part of a redraw and record the four frames that show it. The
    /// frame clock stands still while the reader thread works, so a slow test
    /// computer does not make the redraw longer.
    pub(super) fn write_part(&mut self, bytes: &str) {
        self.feed(bytes);
        let deadline = Instant::now() + SETTLE_LIMIT;
        self.frame_time = 0.0;
        while !self.panel().conversation_is_settled() {
            self.step(Vec::new());
            assert!(Instant::now() < deadline, "the conversation did not come to rest");
            self.wait_for_workers();
        }
        self.frame_time = FRAME_TIME;
        self.run_frames(4);
    }

    /// Show and record frames until the conversation and the view are at rest.
    pub(super) fn run_to_rest(&mut self) {
        let deadline = Instant::now() + SETTLE_LIMIT;
        let mut quiet = 0;
        while quiet < QUIET_FRAMES {
            self.step(Vec::new());
            let panel = self.panel();
            let conversation = panel.conversation();
            let busy = !panel.conversation_is_settled()
                || conversation.is_page_job_in_flight()
                || conversation.is_awaiting_post_reset_tail();
            let moving = self
                .app
                .panel_render_caches
                .conversation_views
                .get(&PANEL)
                .is_some_and(|view| {
                    view.paging_state().reflow_restore.is_some()
                        || view.is_scroll_animating()
                        || view
                            .place_hold
                            .active()
                            .is_some_and(|hold| !hold.exhausted || hold.fit != PlaceFit::Gone)
                });
            quiet = if busy || moving { 0 } else { quiet + 1 };
            assert!(Instant::now() < deadline, "the conversation did not come to rest");
            self.wait_for_workers();
        }
    }

    /// Show and record a fixed number of frames.
    pub(super) fn run_frames(&mut self, count: usize) {
        for _ in 0..count {
            self.step(Vec::new());
            self.wait_for_workers();
        }
    }

    pub(super) fn step(&mut self, events: Vec<Event>) {
        let output = self.frame(events);
        let Some(sample) = self.sample(&output) else {
            return;
        };
        if let Some(last) = self.last.take() {
            self.compare(&last, &sample);
        }
        self.last = Some(sample);
    }

    fn settle_unrecorded(&mut self) {
        let deadline = Instant::now() + SETTLE_LIMIT;
        loop {
            let _ = self.frame(Vec::new());
            let ready = self.panel().conversation().current().is_some() && self.panel().conversation_is_settled();
            self.wait_for_workers();
            if ready {
                break;
            }
            assert!(Instant::now() < deadline, "the conversation did not settle");
        }
        let mut clock = self.clock;
        let screen = self.screen;
        let ctx = self.ctx.clone();
        settle_startup_background_work(&mut self.app, &[PANEL], |app| {
            clock += 1.0 / 60.0;
            let mut input = raw_input(screen, None);
            input.time = Some(clock);
            let _ = run_app_frame_with_input(&ctx, app, input);
        });
        self.clock = clock;
    }

    /// Run `action` and the frames after it as an intended change of the position.
    pub(super) fn intended(&mut self, action: impl FnOnce(&mut Self)) {
        let known = self.jumps.len();
        action(self);
        self.run_to_rest();
        self.jumps.truncate(known);
    }

    /// Turn the wheel until the end is about `points` below the viewport.
    pub(super) fn read_higher(&mut self, points: f32) {
        assert!(self.leave_end(points), "the wheel must leave the end");
    }

    /// Turn the wheel, and tell whether the view stays away from the end.
    pub(super) fn leave_end(&mut self, points: f32) -> bool {
        let known = self.jumps.len();
        self.turn_wheel(points);
        self.run_to_rest();
        self.jumps.truncate(known);
        !self.view().is_following_tail()
    }

    /// Turn the wheel and wait until its movement ends. The movement is not recorded.
    fn turn_wheel(&mut self, points: f32) {
        let over_list = self.scroll_rect_on_screen().center();
        let known = self.jumps.len();
        let mut left = points;
        while left > 0.0 {
            let delta = left.min(60.0);
            left -= delta;
            self.step(vec![Event::PointerMoved(over_list), wheel(delta)]);
        }
        self.step(vec![Event::PointerGone]);
        let end = self.clock + WHEEL_SECONDS;
        let mut offset = None;
        while offset != self.last.as_ref().map(|sample| sample.offset) {
            offset = self.last.as_ref().map(|sample| sample.offset);
            self.run_frames(1);
        }
        // The text rests, so one frame shows the time until the person reads.
        self.frame_time = (end - self.clock).max(FRAME_TIME);
        self.run_frames(1);
        self.frame_time = FRAME_TIME;
        self.jumps.truncate(known);
    }

    /// Turn the wheel in bursts and record the frames of rest between them.
    pub(super) fn scroll_through(&mut self, points: f32) {
        let mut left = points;
        while left > 0.0 {
            self.turn_wheel(600.0);
            self.run_to_rest();
            left -= 600.0;
        }
    }

    /// Go to a place that was not on the screen before and record what the text
    /// does after the first frame that shows it.
    pub(super) fn visit(&mut self, offset: f32) {
        self.view_mut().set_scroll_offset_y(offset);
        self.last = None;
        self.run_to_rest();
    }

    /// Click the last row on the screen that shows `text`, and record the frames after the click.
    pub(super) fn click_row(&mut self, text: &str) {
        let pos = self.row_on_screen(text);
        self.step(vec![Event::PointerMoved(pos), button(pos, true)]);
        self.step(vec![button(pos, false)]);
        self.step(vec![Event::PointerGone]);
        self.run_to_rest();
    }

    /// The text that the copy shortcut gives. The frame is not recorded.
    pub(super) fn copied(&mut self) -> String {
        let commands = self.frame(vec![Event::Copy]).platform_output.commands;
        commands
            .into_iter()
            .filter_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
            .collect()
    }

    /// Place on the last row on the screen that shows `text`.
    pub(super) fn row_on_screen(&mut self, text: &str) -> Pos2 {
        let output = self.frame(Vec::new());
        let viewport = self.scroll_rect_on_screen();
        let mut found = Vec::new();
        for clipped in &output.shapes {
            collect_rows(
                &clipped.shape,
                clipped.clip_rect.intersect(viewport),
                Rangef::EVERYTHING,
                &mut found,
            );
        }
        let column = self.column_on_screen().expect("a column");
        let (_, top) = found
            .iter()
            .rfind(|(row, _)| row.contains(text))
            .expect("the row is on the screen");
        Pos2::new(column.min + 60.0, top + 6.0)
    }

    pub(super) fn set_focus(&mut self, focused: bool) {
        self.focused = focused;
        self.step(vec![Event::WindowFocused(focused)]);
        self.run_frames(6);
    }

    /// Another panel or the canvas gets the input focus.
    pub(super) fn leave_panel(&mut self) {
        self.app.board.focused = None;
        self.ctx.memory_mut(|memory| {
            if let Some(field) = memory.focused() {
                memory.surrender_focus(field);
            }
        });
        self.run_to_rest();
    }

    pub(super) fn set_view(&mut self, view: PanelView) {
        self.panel_mut().set_view(view);
        if view == PanelView::Conversation {
            self.run_to_rest();
        } else {
            // Nothing builds the conversation while the terminal shows.
            self.run_frames(TERMINAL_FRAMES);
        }
    }

    pub(super) fn set_width(&mut self, width: f32) {
        self.panel_mut().layout.size[0] = width;
        self.run_to_rest();
    }

    /// Drag the edge of the panel to `width`, by `step` points in each frame.
    pub(super) fn drag_width(&mut self, width: f32, step: f32) {
        let mut now = self.panel().layout.size[0];
        while (now - width).abs() > 0.01 {
            now += (width - now).clamp(-step, step);
            self.panel_mut().layout.size[0] = now;
            self.step(Vec::new());
        }
    }

    pub(super) fn set_height(&mut self, height: f32) {
        self.panel_mut().layout.size[1] = height;
        self.run_to_rest();
    }

    pub(super) fn set_zoom(&mut self, zoom: f32) {
        self.app.canvas_view.zoom = zoom;
        self.run_to_rest();
    }

    pub(super) fn set_draft(&mut self, text: &str) {
        let composer = self
            .app
            .panel_render_caches
            .conversation_composers
            .get_mut(&PANEL)
            .expect("composer");
        if text.is_empty() {
            composer.draft.text.clear();
        } else {
            composer.draft.set_text(text).expect("valid draft");
        }
        self.run_to_rest();
    }

    pub(super) fn last_sample(&self) -> Sample {
        self.last.clone().expect("a recorded frame")
    }

    /// Wait until a hold is over, and give the free space that stays below the end.
    pub(super) fn space_at_rest(&mut self) -> f32 {
        self.run_frames(HOLD_FRAMES);
        self.view().free_space()
    }

    /// Record a jump when the first row of `before` that shows now has moved.
    pub(super) fn compare_with(&mut self, before: &Sample) {
        let now = self.last_sample();
        self.compare(before, &now);
    }

    pub(super) fn scroll_rect_on_screen(&self) -> Rect {
        let canvas = self.app.canvas_rect(&self.ctx);
        let local = self.view().last_scroll_rect();
        Rect::from_min_max(
            self.app.canvas_to_screen(canvas, local.min),
            self.app.canvas_to_screen(canvas, local.max),
        )
    }

    /// The reading column, without the turn outline beside it.
    fn column_on_screen(&self) -> Option<Rangef> {
        let canvas = self.app.canvas_rect(&self.ctx);
        let column = self.view().last_layout().column_rect?;
        let left = self.app.canvas_to_screen(canvas, column.min).x;
        let right = self.app.canvas_to_screen(canvas, column.max).x;
        Some(Rangef::new(left - 1.0, right))
    }

    fn sample(&self, output: &FullOutput) -> Option<Sample> {
        let panel = self.panel();
        let doc = panel.conversation().current()?;
        if panel.effective_view(true) != PanelView::Conversation {
            return None;
        }
        let view = self.app.panel_render_caches.conversation_views.get(&PANEL)?;
        let viewport = self.scroll_rect_on_screen();
        let column = self.column_on_screen()?;
        let mut found = Vec::new();
        for clipped in &output.shapes {
            if viewport.expand(1.0).contains_rect(clipped.clip_rect) {
                collect_rows(&clipped.shape, clipped.clip_rect, column, &mut found);
            }
        }
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for (text, _) in &found {
            *seen.entry(text.as_str()).or_default() += 1;
        }
        let mut rows: Vec<(String, f32)> = found
            .iter()
            .filter(|(text, _)| seen.get(text.as_str()) == Some(&1) && !is_label(text))
            .cloned()
            .collect();
        rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        Some(Sample {
            rows,
            following: view.is_following_tail(),
            offset: view.scroll_offset_y(),
            viewport,
            column: column.span(),
            closing_space: view.is_closing_space(),
            composer_top: view.composer_top().unwrap_or(0.0) * self.app.canvas_view.zoom,
            revision: doc.revision,
            generation: panel.conversation().history_generation(),
        })
    }

    fn compare(&mut self, last: &Sample, now: &Sample) {
        if self.trace {
            eprintln!(
                "frame {:4} rev {:4} gen {:3} follow {:5} offset {:9.2} viewport {:.0?} column {:.0} rows {:3} first {:?}",
                self.frame_index,
                now.revision,
                now.generation,
                now.following,
                now.offset,
                now.viewport,
                now.column,
                now.rows.len(),
                now.rows.first()
            );
        }
        let mut push = |kind, size: f32, row: &str| {
            self.jumps.push(Jump {
                frame: self.frame_index,
                kind,
                size,
                row: row.to_owned(),
            });
        };
        let same_panel = (last.viewport.width() - now.viewport.width()).abs() < 0.5;
        if same_panel && (last.column - now.column).abs() > 1.0 {
            self.column_changes.push(now.column - last.column);
        }
        if last.following != now.following {
            push(JumpKind::Follow, (now.offset - last.offset).abs(), "");
        }
        let before: HashMap<&str, f32> = last.rows.iter().map(|(text, y)| (text.as_str(), *y)).collect();
        let rewrapped = (last.column - now.column).abs() > 0.5;
        let shared = now.rows.iter().find_map(|(text, y)| {
            let old = before.get(text.as_str()).copied().or_else(|| {
                last.rows
                    .iter()
                    .find(|(old, _)| rewrapped && same_line_start(old, text))
                    .map(|(_, y)| *y)
            })?;
            Some((text, y - old))
        });
        // The end follows the edge of a composer or a card that gets smaller.
        let edge = (now.composer_top - last.composer_top).max(0.0);
        match shared {
            // A card can take the complete height of the panel (`CONV-98`), and
            // then no text was on the screen that could move.
            None if last.viewport.height() < 1.0 => {}
            None if last.following && now.following => {
                // Too far to share a row: the content position of the lower edge
                // shows the movement, also when a card changes the height. Text
                // that keeps its offset has not moved on the screen.
                let (old_end, end) = (last.end(), now.end());
                let same_layout =
                    last.generation == now.generation && (last.viewport.width() - now.viewport.width()).abs() < 0.5;
                if same_layout && now.offset + 1.0 < last.offset && end + 1.0 < old_end {
                    push(JumpKind::Reverse, old_end - end, "");
                }
            }
            None if last.rows.is_empty() || now.rows.is_empty() || now.following => {}
            None => push(JumpKind::Lost, now.viewport.height(), ""),
            Some((text, moved)) if !now.following && !last.following && moved.abs() > 1.0 => {
                push(JumpKind::Anchor, moved, text);
            }
            Some((_, moved)) if now.closing_space && now.following && moved >= 0.0 => {
                self.closing_moves.push(moved);
            }
            Some((text, moved)) if now.following && last.following && moved > edge + 1.0 => {
                push(JumpKind::Reverse, moved, text);
            }
            Some(_) => {}
        }
    }

    pub(super) fn of_kind(&self, kind: JumpKind) -> usize {
        self.jumps.iter().filter(|jump| jump.kind == kind).count()
    }
}

/// The name of the workspace on the canvas, or the label above the first loaded
/// message, which goes up when an older page comes in.
fn is_label(text: &str) -> bool {
    text == WORKSPACE || text.ends_with(" earlier messages") || text.ends_with(" earlier messages…")
}

/// Another width can end a row after another word. The row keeps its start.
fn same_line_start(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    long.strip_prefix(short).is_some_and(|rest| rest.starts_with(' '))
}

pub(super) fn wheel(delta: f32) -> Event {
    Event::MouseWheel {
        source: egui::MouseWheelSource::Trackpad,
        unit: MouseWheelUnit::Point,
        delta: Vec2::new(0.0, delta),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    }
}

pub(super) fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

/// Buttons that each picture and each code block repeats. They do not identify a place.
const CONTROL_LABELS: [&str; 2] = ["Open", "Copy"];

/// The rows of text that occur one time in `list`, with the screen y of their top edge.
pub(in crate::app::panels) fn painted_rows(output: &egui::FullOutput, list: Rect) -> Vec<(String, f32)> {
    let mut rows = Vec::new();
    for clipped in &output.shapes {
        collect_rows(&clipped.shape, list, list.x_range(), &mut rows);
    }
    let all = rows.clone();
    rows.retain(|(text, _)| all.iter().filter(|(other, _)| other == text).count() == 1);
    rows
}

/// The rows of `shape` that are completely inside `clip` and start in the text `column`.
fn collect_rows(shape: &Shape, clip: Rect, column: Rangef, out: &mut Vec<(String, f32)>) {
    match shape {
        Shape::Text(text) if column.contains(text.pos.x) => {
            for row in &text.galley.rows {
                let label = row.text();
                let label = label.trim();
                let top = text.pos.y + row.rect().min.y;
                let bottom = text.pos.y + row.rect().max.y;
                let inside = clip.contains(Pos2::new(clip.center().x, top)) && bottom <= clip.max.y;
                if label.chars().count() >= 4 && inside && !CONTROL_LABELS.contains(&label) {
                    out.push((label.to_owned(), top));
                }
            }
        }
        Shape::Vec(children) => {
            for child in children {
                collect_rows(child, clip, column, out);
            }
        }
        _ => {}
    }
}
