//! Puts the transcript rows that an Agy form covers back above the screen rows
//! (CONV-190), so the Conversation keeps them while the form is open.

use std::collections::HashMap;

use horizon_conversation::{AgentKind, AgyCoveredRows};

use super::extract::{ExtractedTerminalLines, GridSnapshot};
use super::scroll_tracker::TrackerTransition;
use crate::panel::PanelId;

/// The covered rows of the panels that run Agy.
#[derive(Default)]
pub(super) struct CoveredRowsByPanel(HashMap<PanelId, CoveredRows>);

impl CoveredRowsByPanel {
    /// The lines of `snapshot`, with the rows that a form covers.
    pub(super) fn extract(
        &mut self,
        panel_id: PanelId,
        agent_kind: AgentKind,
        stream_epoch: (u64, u64),
        snapshot: GridSnapshot,
    ) -> ExtractedTerminalLines {
        let transition = snapshot.transition();
        let mut extracted = snapshot.into_terminal_lines_with_hrows();
        if agent_kind == AgentKind::Agy {
            let covered = self.0.entry(panel_id).or_default();
            covered.restore(stream_epoch, transition, &mut extracted);
        } else {
            self.remove(panel_id);
        }
        extracted
    }

    pub(super) fn remove(&mut self, panel_id: PanelId) {
        self.0.remove(&panel_id);
    }
}

#[derive(Default)]
struct CoveredRows {
    rows: AgyCoveredRows,
    stream_epoch: (u64, u64),
    hist_rows_pushed: u64,
}

impl CoveredRows {
    fn restore(
        &mut self,
        stream_epoch: (u64, u64),
        transition: TrackerTransition,
        extracted: &mut ExtractedTerminalLines,
    ) {
        if transition == TrackerTransition::AlternateScreen {
            return;
        }
        let known_pushed = self.hist_rows_pushed;
        let is_one_stream = transition == TrackerTransition::Continuous
            && stream_epoch == self.stream_epoch
            && (extracted.tail_hist_start_hrow..=extracted.total_hist_rows_pushed).contains(&known_pushed);
        self.stream_epoch = stream_epoch;
        self.hist_rows_pushed = extracted.total_hist_rows_pushed;

        let lines = &mut extracted.lines.lines;
        let hrows = &mut extracted.line_start_hrows;
        let screen_start = hrows.partition_point(Option::is_some);
        let mut scrolled_start = screen_start;
        if is_one_stream {
            scrolled_start = hrows[..screen_start].partition_point(|hrow| hrow.is_some_and(|row| row < known_pushed));
        } else {
            self.rows.forget();
        }
        let covered = self
            .rows
            .read(&lines[scrolled_start..screen_start], &lines[screen_start..]);
        hrows.splice(screen_start..screen_start, covered.iter().map(|_| None));
        lines.splice(screen_start..screen_start, covered);
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
    use horizon_conversation::{Block, BlockBody, ConversationDocument, document};

    use super::*;
    use crate::panel::conversation::extract::extract_grid_snapshot_from_term;
    use crate::panel::conversation::scroll_tracker::ConversationScrollTracker;

    const PANEL: PanelId = PanelId(7);
    const ROWS: usize = 24;
    const COLUMNS: usize = 102;
    /// The first mark on a screen with the composer.
    const FIRST_ON_SCREEN: usize = 7;
    const MARKS: usize = 26;
    const QUESTION: &str = include_str!("../../../../horizon-conversation/tests/fixtures/agy-1-6-2-question.txt");
    const COMMAND: &str = include_str!("../../../../horizon-conversation/tests/fixtures/agy-1-6-2-command.txt");

    struct Size {
        columns: usize,
        rows: usize,
    }

    impl Dimensions for Size {
        fn total_lines(&self) -> usize {
            self.rows
        }

        fn screen_lines(&self) -> usize {
            self.rows
        }

        fn columns(&self) -> usize {
            self.columns
        }
    }

    /// An Agy screen that shows numbered marks above the composer.
    struct Session {
        term: Term<VoidListener>,
        parser: Processor<StdSyncHandler>,
        tracker: ConversationScrollTracker,
        covered: CoveredRowsByPanel,
        epoch: (u64, u64),
    }

    impl Session {
        /// A session that shows the marks from `first`. The first marks are in
        /// the scrollback when the screen has no place for all.
        fn new(first: usize) -> Self {
            let size = Size {
                columns: COLUMNS,
                rows: ROWS,
            };
            let mut session = Self {
                term: Term::new(Config::default(), &size, VoidListener),
                parser: Processor::default(),
                tracker: ConversationScrollTracker::default(),
                covered: CoveredRowsByPanel::default(),
                epoch: (1, 0),
            };
            let rule = "─".repeat(COLUMNS - 2);
            let marks = marks(first, MARKS).join("\r\n");
            session.write(&format!("{marks}\r\n{rule}\r\n>\r\n{rule}\r\n? for shortcuts"));
            session
        }

        fn write(&mut self, text: &str) {
            self.parser.advance(&mut self.term, text.as_bytes());
        }

        /// Draw `form` in the place of the composer, without a scroll. Return the
        /// first mark that the screen still shows.
        fn open_form(&mut self, form: &[String]) -> usize {
            let first = MARKS + form.len() + 1 - ROWS;
            let rows = [marks(first, MARKS), form.to_vec()].concat();
            self.write(&format!("\x1b[H{}\x1b[J", rows.join("\x1b[K\r\n")));
            first
        }

        fn read(&mut self) -> ExtractedTerminalLines {
            let snapshot = extract_grid_snapshot_from_term(&self.term, &mut self.tracker);
            let extracted = self.covered.extract(PANEL, AgentKind::Agy, self.epoch, snapshot);
            assert_eq!(extracted.lines.lines.len(), extracted.line_start_hrows.len());
            extracted
        }

        /// The marks below the scrollback.
        fn marks_below_scrollback(&mut self) -> Vec<String> {
            let extracted = self.read();
            let screen = extracted.line_start_hrows.iter().position(Option::is_none);
            let rows = &extracted.lines.lines[screen.expect("rows of the screen")..];
            let texts = rows.iter().map(|line| line.text.trim_end().to_owned());
            texts.filter(|text| text.contains("Mark")).collect()
        }

        fn document(&mut self) -> ConversationDocument {
            document::build(AgentKind::Agy, &self.read().lines, None)
        }
    }

    fn marks(first: usize, last: usize) -> Vec<String> {
        (first..=last).map(|row| format!("  Mark {row:02}.")).collect()
    }

    fn command_form(columns: usize) -> Vec<String> {
        let rule = "─".repeat(columns - 2);
        [
            "\x1b[1mCommand\x1b[0m",
            &rule,
            "",
            "read-log --all",
            "",
            "Do you want to proceed?",
            "> 1. Yes",
            "  2. No",
            "",
            "  ↑/↓ Navigate · ctrl+r Review",
            "esc to cancel",
        ]
        .map(str::to_owned)
        .to_vec()
    }

    /// The form with `title` at the end of a recorded screen, for this terminal.
    fn recorded_form(screen: &str, title: &str) -> Vec<String> {
        let title = format!("\x1b[1m\x1b[33m{title}\x1b[0m\n");
        let start = screen.rfind(&title).expect("the form");
        let rule = format!("\x1b[90m{}\x1b[39m", "─".repeat(COLUMNS - 2));
        let rows = screen[start..].lines().map(|row| {
            if row.contains("───") {
                rule.clone()
            } else {
                row.to_owned()
            }
        });
        rows.take_while(|row| !row.contains("esc to cancel"))
            .chain(["esc to cancel".to_owned()])
            .collect()
    }

    #[test]
    fn a_form_keeps_the_rows_that_it_covers() {
        let mut session = Session::new(1);
        assert_eq!(session.marks_below_scrollback(), marks(FIRST_ON_SCREEN, MARKS));
        assert!(session.open_form(&command_form(COLUMNS)) > FIRST_ON_SCREEN);
        for _ in 0..2 {
            assert_eq!(session.marks_below_scrollback(), marks(FIRST_ON_SCREEN, MARKS));
        }
    }

    #[test]
    fn a_form_in_the_first_screen_after_a_resume_keeps_the_rows() {
        // A short session has no scrollback.
        let mut session = Session::new(FIRST_ON_SCREEN);
        assert!(session.read().line_start_hrows.iter().all(Option::is_none));
        session.open_form(&command_form(COLUMNS));
        assert_eq!(session.marks_below_scrollback(), marks(FIRST_ON_SCREEN, MARKS));
    }

    #[test]
    fn a_form_that_was_open_before_the_first_read_covers_unknown_rows() {
        let mut session = Session::new(1);
        let first = session.open_form(&command_form(COLUMNS));
        assert_eq!(session.marks_below_scrollback(), marks(first, MARKS));
    }

    #[test]
    fn an_open_form_stays_the_last_part_with_the_same_options() {
        for form in [recorded_form(COMMAND, "Command"), recorded_form(QUESTION, "Question")] {
            let mut known = Session::new(1);
            let _ = known.read();
            let first = known.open_form(&form);
            assert_eq!(known.marks_below_scrollback(), marks(FIRST_ON_SCREEN, MARKS));
            let mut unknown = Session::new(1);
            unknown.open_form(&form);
            assert_eq!(unknown.marks_below_scrollback(), marks(first, MARKS));

            let (known, unknown) = (known.document(), unknown.document());
            assert_eq!(known.permission_prompt, unknown.permission_prompt);
            let question = |document: &ConversationDocument| {
                let last: Option<&Block> = document.blocks.last();
                match last.map(|block| &block.body) {
                    Some(BlockBody::Question(question)) => Some(question.clone()),
                    _ => None,
                }
            };
            assert_eq!(question(&known), question(&unknown));
            let options = question(&known).map_or(0, |open| open.options.len())
                + known.permission_prompt.map_or(0, |open| open.options.len());
            assert!(options >= 2, "the form is open");
        }
    }

    #[test]
    fn a_new_stream_ends_the_memory() {
        let mut session = Session::new(1);
        let _ = session.read();
        let first = session.open_form(&command_form(COLUMNS));
        // `/clear` and a new process start another stream.
        session.epoch = (2, 0);
        assert_eq!(session.marks_below_scrollback(), marks(first, MARKS));
    }

    #[test]
    fn another_terminal_width_ends_the_memory() {
        let mut session = Session::new(1);
        let _ = session.read();
        let first = session.open_form(&command_form(COLUMNS));
        assert_eq!(session.marks_below_scrollback(), marks(FIRST_ON_SCREEN, MARKS));
        // The rule of the form keeps its columns until Agy draws it again.
        let columns = COLUMNS + 4;
        session.term.resize(Size { columns, rows: ROWS });
        assert_eq!(session.marks_below_scrollback(), marks(first, MARKS));
        session.open_form(&command_form(columns));
        assert_eq!(session.marks_below_scrollback(), marks(first, MARKS));
    }

    #[test]
    fn the_alternate_screen_keeps_the_memory() {
        let mut session = Session::new(1);
        let _ = session.read();
        session.write("\x1b[?1049hfull diff");
        let _ = session.read();
        session.write("\x1b[?1049l");
        session.open_form(&command_form(COLUMNS));
        assert_eq!(session.marks_below_scrollback(), marks(FIRST_ON_SCREEN, MARKS));
    }

    #[test]
    fn a_closed_panel_has_no_memory() {
        let mut session = Session::new(1);
        let _ = session.read();
        session.covered.remove(PANEL);
        let first = session.open_form(&command_form(COLUMNS));
        assert_eq!(session.marks_below_scrollback(), marks(first, MARKS));
    }
}
