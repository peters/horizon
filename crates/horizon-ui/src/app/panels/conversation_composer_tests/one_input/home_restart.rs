//! The lines of a restarted home can arrive before its screen, which has the keyboard and paste modes (CONV-329).

use alacritty_terminal::term::TermMode;
use egui::{Event, Key, Modifiers};
use horizon_core::sync::{SyncInputOutcome, SyncLineLogBatch, SyncPanelMirrorState};
use horizon_core::{PanelView, Terminal};
use horizon_netsim::{LinkProxy, ProfileName, ProxyConfig};
use horizon_sync_protocol::ScreenSnapshot;

use super::super::background_shell::{SyncedAway, synced_away_claude_panel_via};
use super::super::refused_delivery::{composer, run_until, sent_inputs};
use super::super::stop_recovery::empty_claude_screen;
use super::super::{frame, key_press, key_release};
use super::{outcomes, ready, send};

const MESSAGE: &str = "Check pier 7\nThen check pier 8";

/// The link stands still, so only the test brings news to the mirror.
fn ready_pair_on_a_frozen_link() -> (SyncedAway, LinkProxy) {
    let mut link = None;
    let pair = synced_away_claude_panel_via(|url| {
        let address = url.strip_prefix("ws://").and_then(|url| url.strip_suffix("/sync"));
        let target = address.and_then(|address| address.parse().ok()).expect("home address");
        let config = ProxyConfig::for_target(target, ProfileName::Clean.profile());
        let proxy = LinkProxy::start(config).expect("test link");
        let endpoint = format!("ws://{}/sync", proxy.local_addr());
        link = Some(proxy);
        endpoint
    });
    let (pair, link) = (ready(pair), link.expect("test link"));
    link.freeze();
    (pair, link)
}

fn mirror(pair: &SyncedAway) -> &Terminal {
    let panel = pair.away_app.board.panel(pair.away_panel_id).expect("mirror");
    panel.terminal().expect("terminal")
}

fn takes_paste(pair: &SyncedAway) -> bool {
    mirror(pair).mode().contains(TermMode::BRACKETED_PASTE)
}

fn show(pair: &SyncedAway, state: &SyncPanelMirrorState) {
    let handle = mirror(pair).sync_mirror_for_test().expect("handle");
    assert!(handle.apply_mirror_state(state), "news for the mirror");
}

/// The first line batch of the restarted home. Its screen is not here yet.
fn show_lines_of_a_restarted_home(pair: &SyncedAway) -> SyncPanelMirrorState {
    let (node, panel) = pair.away_app.sync.remote_panel_key(pair.away_panel_id).expect("key");
    let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
    let old = subscriber.panel_mirror(&node, &panel).expect("mirror state");
    assert!(old.screen().is_some() && takes_paste(pair));

    let mut state = SyncPanelMirrorState::new(node.clone(), panel.clone());
    let mut batch = SyncLineLogBatch::default();
    (batch.node_id, batch.panel_id, batch.epoch) = (node, panel, old.epoch() + 1);
    batch.lines = vec!["The home is back.".into()];
    let _ = state.apply_line_log_batch(&batch);
    assert!(state.screen().is_none());
    show(pair, &state);
    state
}

fn paste(pair: &mut SyncedAway, text: &str) {
    let _ = frame(&pair.away_ctx, &mut pair.away_app, vec![Event::Paste(text.into())]);
    assert_eq!(composer(pair).draft.text, text);
}

#[test]
fn sync_message_of_two_lines_goes_as_one_paste_before_the_screen_of_a_restarted_home() {
    let (mut pair, link) = ready_pair_on_a_frozen_link();
    let before = pair.home_line();
    let _ = show_lines_of_a_restarted_home(&pair);

    paste(&mut pair, MESSAGE);
    send(&mut pair, "");
    link.unfreeze();
    run_until(&mut pair, "the text at the home", |pair| pair.home_typed_since(&before));
    let screen = String::from_utf8(empty_claude_screen().to_vec()).expect("text");
    let shown = MESSAGE.replace('\n', "\r\n  ");
    let with_text = screen.replace("❯\u{a0}", &format!("❯\u{a0}{shown}"));
    assert_ne!(with_text, screen);
    pair.show_at_home(with_text.as_bytes(), "Then check pier 8");
    run_until(&mut pair, "the result", |pair| {
        composer(pair).deliveries.oldest_one_input().is_none()
    });
    assert_eq!(outcomes(&pair), [Some(SyncInputOutcome::Delivered)]);
    assert_eq!(composer(&pair).submit_error(), None);
    run_until(&mut pair, "the Enter at the home", |pair| {
        pair.typed_at_home().ends_with('\r')
    });
    assert_eq!(pair.typed_at_home(), format!("\x1b[200~{MESSAGE}\x1b[201~\r"));
}

#[test]
fn sync_message_goes_without_paste_marks_when_the_restarted_home_takes_no_paste() {
    let (mut pair, _link) = ready_pair_on_a_frozen_link();
    let mut state = show_lines_of_a_restarted_home(&pair);
    assert!(takes_paste(&pair), "the last known mode");

    let mut screen = ScreenSnapshot::default();
    let key = pair.away_app.sync.remote_panel_key(pair.away_panel_id).expect("key");
    (screen.node_id, screen.panel_id) = key;
    screen.epoch = state.epoch();
    (screen.tail_line_no, screen.screen_rev, screen.rows, screen.cols) = (1, 1, 40, 120);
    let _ = state.apply_screen_snapshot(&screen);
    assert!(state.screen().is_some());
    show(&pair, &state);
    assert!(!takes_paste(&pair), "the screen decides");

    paste(&mut pair, "North");
    let press = vec![key_press(Key::Enter, Modifiers::NONE)];
    let _ = frame(&pair.away_ctx, &mut pair.away_app, press);
    assert_eq!(sent_inputs(&pair), 1, "the text");
    assert!(composer(&pair).deliveries.oldest_one_input().is_none());
    assert!(composer(&pair).deliveries.waiting(), "its Enter comes later");
}

/// The agent reads Shift+Enter as a new line in its field, and Enter as the end of the message.
#[test]
fn sync_shift_enter_in_the_terminal_view_stays_shift_enter_before_the_screen_of_a_restarted_home() {
    let (mut pair, link) = ready_pair_on_a_frozen_link();
    link.unfreeze();
    let kitty_keys = [b"\x1b[=1;1u", empty_claude_screen()].concat();
    pair.show_at_home(&kitty_keys, "plan mode on");
    run_until(&mut pair, "the keyboard mode on the away device", |pair| {
        mirror(pair).mode().contains(TermMode::DISAMBIGUATE_ESC_CODES)
    });
    let panel = pair.away_app.board.panel_mut(pair.away_panel_id).expect("mirror");
    panel.set_view(PanelView::Terminal);
    for _ in 0..3 {
        let _ = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
    }
    link.freeze();
    let _ = show_lines_of_a_restarted_home(&pair);
    assert_eq!(pair.typed_at_home(), "");

    let press = vec![key_press(Key::Enter, Modifiers::SHIFT)];
    let _ = frame(&pair.away_ctx, &mut pair.away_app, press);
    let release = vec![key_release(Key::Enter, Modifiers::SHIFT)];
    let _ = frame(&pair.away_ctx, &mut pair.away_app, release);
    assert_eq!(sent_inputs(&pair), 1);
    link.unfreeze();
    run_until(&mut pair, "the key at the home", |pair| {
        !pair.typed_at_home().is_empty()
    });
    run_until(&mut pair, "the result", |pair| {
        outcomes(pair).iter().all(Option::is_some)
    });
    assert_eq!(pair.typed_at_home(), "\x1b[13;2u");
}
