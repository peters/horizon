//! The detailed transcript view of Codex and Claude Code takes no text (SYNC-220).
//!
//! A message that goes there is lost, because the view reads only its own keys. The home refuses the text and its
//! Enter, so the away device keeps the text. Keys pass, because a person scrolls and closes the view with them. The rest
//! of an open paste passes too: without its end mark the agent would read later keys as text.

use super::Part;

/// Why the start of a message does not go out.
pub(super) const NOT_TYPED: &str =
    "the terminal shows the detailed view of the agent, so nothing was typed; close the view and send again";
/// Why the Enter does not go out when its text went out before the view opened.
pub(super) const ENTER_NOT_SENT: &str = "the terminal shows the detailed view of the agent, so Enter was not sent; \
     close the view and check the text in the input field";
/// One character can be a key of the view, so it goes out. The Enter behind it is then not the end of a message.
pub(super) const TOOK_CHARACTER: &str =
    "the detailed view of the agent was open and took the character; Enter was not sent. Close the view and send again";

/// Why `part` must not go to an agent that shows the view. `starts_message`: no text of this message went out.
pub(super) fn refusal(part: Part, starts_message: bool) -> Option<&'static str> {
    match part {
        Part::PasteStart { .. } | Part::PlainText if starts_message => Some(NOT_TYPED),
        Part::PasteStart { .. } | Part::PlainText | Part::Enter => Some(ENTER_NOT_SENT),
        Part::PasteRest | Part::OneCharacter(_) | Part::SubmitRowKey => None,
    }
}
