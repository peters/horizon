//! The empty Conversation page of a new agent that runs at the home (SYNC-246, CONV-343).

use std::time::{Duration, Instant};

use horizon_core::ConversationFallback;
use horizon_core::sync::RemoteConversationStatus;

use super::super::super::panel_chrome::view_toggle::remote_fallback;
use super::super::conversation_composer_tests::find_text_rect;
use super::restart::snapshot;
use super::{AwayMirrorFixture, setup_away_with_replay, step_panels_only};

const RULE: &str = "────────────────────────────────────────";
const TITLE: &str = "No messages";

fn claude(notice: &str) -> String {
    format!(
        "\x1b[?2004h\x1b[2J\x1b[3J\x1b[H  Claude Code v2.1.358\r\n{notice}\r\n{RULE}\r\n❯\u{a0}\r\n{RULE}\r\n  ⏵⏵ auto mode on\r\n"
    )
}

/// Step frames until `done` holds, and tell whether the last frame shows the page.
fn shows_page_when(fx: &mut AwayMirrorFixture, done: impl Fn(&RemoteConversationStatus) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let ready = done(&snapshot(fx).status);
        let output = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        if ready {
            return find_text_rect(&output, TITLE).is_some();
        }
        assert!(Instant::now() < deadline, "the away device must receive the new state");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn sync_away_a_new_agent_shows_the_empty_page_until_a_sign_in_or_the_first_turn() {
    let mut fx = setup_away_with_replay(claude("").into_bytes());
    let is_page = |status: &RemoteConversationStatus| matches!(status, RemoteConversationStatus::Document(doc) if doc.blocks.is_empty());
    assert!(shows_page_when(&mut fx, is_page));
    assert_eq!(snapshot(&fx).stream_epoch, 0);

    fx.src_term
        .write_input(claude("  Not logged in. Log in with /login").as_bytes());
    let terminal = |status: &RemoteConversationStatus| matches!(status, RemoteConversationStatus::Fallback(_));
    assert!(!shows_page_when(&mut fx, terminal));
    assert_eq!(
        remote_fallback(Some(&snapshot(&fx))),
        Some(ConversationFallback::NoConversationForm)
    );

    fx.src_term.write_input(claude("").as_bytes());
    assert!(shows_page_when(&mut fx, is_page));
    fx.src_term
        .write_input("\x1b[2J\x1b[3J\x1b[H❯ When is high water?\r\n\r\n⏺ High water is at 14:20.\r\n".as_bytes());
    let turn = |status: &RemoteConversationStatus| matches!(status, RemoteConversationStatus::Document(doc) if !doc.blocks.is_empty());
    assert!(!shows_page_when(&mut fx, turn));
    assert_ne!(snapshot(&fx).stream_epoch, 0);
}
