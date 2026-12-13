//! One local click can straddle a worker read of the same question card.

use std::time::{Duration, Instant};

use egui::{Context, Event, PointerButton};
use horizon_conversation::ComposerAction;
use horizon_core::{ConversationWorker, Panel, Terminal};

use super::ComposerWidgetState;
use super::card_space::QueuedWrite;

const CLICK_WINDOW: Duration = Duration::from_millis(250);
const CHECK_INTERVAL: Duration = Duration::from_millis(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct QuestionCheck {
    terminal_id: u64,
    generation: u64,
    last_frame: u64,
    deadline: Instant,
}

impl QuestionCheck {
    fn new(terminal: &Terminal, frame: u64, now: Instant) -> Self {
        Self {
            terminal_id: terminal.instance_id(),
            generation: terminal.content_generation(),
            last_frame: frame,
            deadline: now + CLICK_WINDOW,
        }
    }

    fn accepts(&self, terminal: &Terminal, frame: u64, now: Instant) -> bool {
        self.terminal_id == terminal.instance_id()
            && self.generation == terminal.content_generation()
            && frame == self.last_frame.saturating_add(1)
            && now < self.deadline
    }
}

fn intervening_input(ctx: &Context, clicked: bool) -> bool {
    ctx.input(|input| {
        !input.focused
            || !input.raw.dropped_files.is_empty()
            || input.raw.events.iter().any(|event| match event {
                Event::PointerButton {
                    button: PointerButton::Primary,
                    ..
                } => !clicked,
                Event::PointerButton { .. }
                | Event::MouseWheel { .. }
                | Event::WindowFocused(false)
                | Event::Key { pressed: true, .. }
                | Event::Text(_)
                | Event::Cut
                | Event::Paste(_)
                | Event::Ime(egui::ImeEvent::Commit(_) | egui::ImeEvent::Preedit { .. }) => true,
                _ => false,
            })
    })
}

impl ComposerWidgetState {
    /// Hold only an unsent click. The card clears the check if its key changes.
    /// On release the ordinary dispatch path still verifies the live document,
    /// process, draft and pending writes before any bytes can leave.
    pub(crate) fn check_local_question_click(
        &mut self,
        ctx: &Context,
        panel: &mut Panel,
        frame: u64,
        now: Instant,
        reader: Option<&ConversationWorker>,
        actions: &mut Vec<ComposerAction>,
    ) {
        let checking = match self.last_queued_write {
            Some(QueuedWrite::Checking(check)) => Some(check),
            _ => None,
        };
        let clicked = matches!(actions.as_slice(), [ComposerAction::OpenQueuedQuestions]);
        if !clicked && checking.is_none() {
            return;
        }
        if clicked
            && let Some(worker) = reader
            && !panel.conversation_is_settled()
        {
            panel.conversation_mut().prioritize_pending_read();
            panel.update_conversation(worker, true, true);
        }
        let terminal = panel.terminal().filter(|_| reader.is_some());
        if checking.is_none() && terminal.is_none_or(|t| panel.conversation().is_settled(t)) {
            return;
        }
        if clicked {
            actions.clear();
        }
        self.last_queued_write = Some(QueuedWrite::Retry);
        if clicked {
            ctx.request_discard("Check the question worker before the next terminal animation");
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(CHECK_INTERVAL);
        }
        let Some(terminal) = terminal else {
            return;
        };
        if (clicked && checking.is_some()) || !actions.is_empty() || intervening_input(ctx, clicked) {
            return;
        }
        let check = if let Some(check) = checking {
            if !check.accepts(terminal, frame, now) {
                return;
            }
            if panel.conversation().is_settled(terminal) {
                self.last_queued_write = None;
                actions.push(ComposerAction::OpenQueuedQuestions);
                return;
            }
            QuestionCheck {
                last_frame: frame,
                ..check
            }
        } else {
            // The button took focus. Typing during the check belongs in the
            // message field and cancels this click, never in the terminal.
            self.request_focus();
            QuestionCheck::new(terminal, frame, now)
        };
        self.last_queued_write = Some(QueuedWrite::Checking(check));
    }
}
