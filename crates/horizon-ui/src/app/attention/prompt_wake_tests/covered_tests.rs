//! Screens of `Claude Code` 2.1.358 over an open permission prompt, and after its end.
use std::time::Duration;

use horizon_core::Attention;

use super::{LIMIT, Rig};

const READY: &str = "✳ Ready";
const MENU: &str = include_str!("screens/menu.txt");
const TRANSCRIPT_VIEW: &str = include_str!("screens/transcript-view.txt");
pub(super) const REFUSED: &str = include_str!("screens/refused.txt");
const SMALLEST_MENU: &str = include_str!("screens/smallest-menu.txt");
const DRAFT_FIELD: &str = "  Send or clear your message to answer · ctrl+s to stash\n\n────────────────────\n\
    ❯\u{a0}half a sentence\n────────────────────\n  ⏸ manual mode on\n";

/// The rows and columns of the panel when the screens were recorded.
const RECORDED: (u16, u16) = (30, 113);
const SMALLEST: (u16, u16) = (6, 36);

impl Rig {
    fn show_text(&mut self, screen: &str) {
        self.show_in(RECORDED, screen);
    }

    /// The program paints `screen` in a panel of `rows` and `columns`.
    pub(super) fn show_in(&mut self, (rows, columns): (u16, u16), screen: &str) {
        self.panel().resize_immediately(rows, columns, 8, 16);
        self.show(READY, &screen.trim_end().replace('\n', "\r\n"));
    }

    fn with_real_menu() -> Self {
        let mut rig = Self::new();
        rig.show_text(MENU);
        rig.settle();
        assert!(rig.notes_menu());
        rig
    }

    /// How long until the panel shows `attention`, with a frame each 50 ms.
    pub(super) fn until(&mut self, attention: Attention) -> Duration {
        let step = Duration::from_millis(50);
        let mut elapsed = Duration::ZERO;
        while self.attention() != attention {
            assert!(elapsed < LIMIT, "the panel never showed {attention:?}");
            self.frame_and_reads(step);
            elapsed += step;
        }
        elapsed
    }

    pub(super) fn frames(&mut self, seconds: u32) {
        for _ in 0..seconds * 10 {
            self.frame_and_reads(Duration::from_millis(100));
        }
    }

    /// One frame after `wait`, the end of the reads that it started, and the frame that they ask for. The clock of the
    /// test does not count the time of a read.
    pub(super) fn frame_and_reads(&mut self, wait: Duration) {
        self.frame(wait);
        let ledger = self.app.attention.worker.as_ref().expect("worker");
        assert!(ledger.wait_until_idle(LIMIT));
        self.app.apply_attention_reads(&self.ctx);
        if self.reads_end() {
            self.frame(Duration::ZERO);
        }
    }

    pub(super) fn number(&self) -> u64 {
        self.app.attention.board().prompt_number(&self.local)
    }
}

/// Whether an open prompt keeps `Needs you` and its number while `screen` covers the menu for 10 s.
fn stays_open_below(size: (u16, u16), screen: &str) -> bool {
    let mut rig = Rig::with_real_menu();
    rig.show_in(size, screen);
    rig.frames(10);
    let stayed = rig.attention() == Attention::NeedsYou;
    rig.show_text(MENU);
    rig.frames(2);
    stayed && rig.attention() == Attention::NeedsYou && rig.number() == 1
}

#[test]
fn a_screen_that_covers_an_open_prompt_keeps_it() {
    let screens = [
        (RECORDED, TRANSCRIPT_VIEW, "the full transcript"),
        (SMALLEST, SMALLEST_MENU, "a panel that is too small"),
        (RECORDED, "", "an empty screen"),
        (
            RECORDED,
            "● Bash(make tide)\n  ⎿  Waiting…\n",
            "a menu that is not painted",
        ),
    ];
    let closed: Vec<_> = screens
        .into_iter()
        .filter(|(size, screen, _)| !stays_open_below(*size, screen))
        .map(|(.., name)| name)
        .collect();
    assert!(closed.is_empty(), "{closed:?}");
}

#[test]
fn a_draft_that_returns_below_an_open_menu_does_not_close_the_prompt() {
    let menu = MENU.replace(" ❯ 1. Yes", "   1. Yes");
    let draft = menu.replace(" tab to amend · esc to cancel\n", DRAFT_FIELD);
    assert!(menu != MENU && draft != menu);
    assert!(stays_open_below(RECORDED, &draft));
}

#[test]
fn a_refused_prompt_closes_within_a_second() {
    let with_draft = REFUSED.replace("❯\u{a0}\n", "❯\u{a0}half a sentence\n");
    assert_ne!(with_draft, REFUSED);
    for screen in [REFUSED, &with_draft] {
        let mut rig = Rig::with_real_menu();
        rig.show_text(screen);
        let elapsed = rig.until(Attention::Idle);
        assert!(elapsed <= Duration::from_secs(1), "{elapsed:?}: {screen}");
    }
}

#[test]
fn a_menu_that_returns_after_a_close_needs_the_person_within_one_read() {
    let mut rig = Rig::with_real_menu();
    rig.show_text(REFUSED);
    rig.until(Attention::Idle);
    rig.show_text(MENU);
    let elapsed = rig.until(Attention::NeedsYou);
    assert!(elapsed <= Duration::from_millis(500), "{elapsed:?}");
    assert_eq!(rig.number(), 2);
}
