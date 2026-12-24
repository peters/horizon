//! The document retained by a mirror should also be the one visible during a network break.

use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_netsim::{LinkProxy, ProfileName, ProxyConfig};

use super::super::{
    AwayMirrorFixture, TURNS, build_synthetic_claude_history, collect_output_texts, setup_away_via, step_panels_only,
};
use super::{read_older_message, snapshot, view};
use crate::conversation_view::ConversationView;

pub(super) fn visible_history(fx: &mut AwayMirrorFixture) -> Vec<String> {
    collect_output_texts(&step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new()))
        .into_iter()
        .filter(|text| text.contains("Basin harbour-"))
        .collect()
}

pub(super) fn interrupt(fx: &AwayMirrorFixture, link: &LinkProxy) {
    // Stopping the home can publish a final offline board before the subscriber disconnects.
    link.set_blackout(true);
    let sub = fx.app.sync.subscriber().expect("subscriber");
    let deadline = Instant::now() + Duration::from_secs(10);
    while sub.hub_supports_conversation() || sub.is_online() {
        assert!(Instant::now() < deadline, "subscriber must observe the break");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn edit_draft_during_break(fx: &mut AwayMirrorFixture) {
    use egui::{Color32, ColorImage, Event, Key, Modifiers, PointerButton, Pos2};

    fn frame(fx: &mut AwayMirrorFixture, events: Vec<Event>) {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, events);
    }

    fn click(fx: &mut AwayMirrorFixture, pos: Pos2) {
        frame(fx, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let button = Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            frame(fx, vec![Event::PointerMoved(pos), button]);
        }
    }

    let id = fx.mirror_id;
    let writes = fx.app.sync.test_input_record_count();
    let field = fx.app.panel_render_caches.conversation_composers[&id]
        .last_field_screen_rect()
        .expect("editable draft");
    click(fx, field.center());
    assert!(fx.app.panel_render_caches.conversation_composers[&id].has_focus(&fx.ctx));
    frame(fx, vec![Event::Text("East".into())]);
    let image = ColorImage::filled([2, 2], Color32::BLUE);
    frame(fx, vec![Event::PasteImage(image.into())]);

    // Run only the local file workers. The upload loop reports an unavailable home separately.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        fx.app.apply_clipboard_image_pastes(&fx.ctx);
        fx.app.poll_composer_attachments();
        let draft = &fx.app.panel_render_caches.conversation_composers[&id].draft;
        assert_eq!(draft.text, "East");
        if let [tile] = draft.attachments.as_slice() {
            assert!(tile.is_image);
            break;
        }
        assert!(Instant::now() < deadline, "the offline pane dropped the paste");
        std::thread::sleep(Duration::from_millis(5));
    }
    frame(fx, Vec::new());
    let remove = fx.app.panel_render_caches.conversation_composers[&id].last_attachment_remove_screen_rects()[0]
        .expect("remove button");
    click(fx, remove.center());
    let draft = &fx.app.panel_render_caches.conversation_composers[&id].draft;
    assert_eq!(draft.attachments.len(), 0);

    click(fx, field.center());
    assert!(fx.app.panel_render_caches.conversation_composers[&id].has_focus(&fx.ctx));
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    frame(fx, vec![enter]);
    let draft = &fx.app.panel_render_caches.conversation_composers[&id].draft;
    assert_eq!(draft.text, "East");
    assert_eq!(fx.app.sync.test_input_record_count(), writes);
}

#[test]
fn sync_offline_reader_keeps_the_painted_older_page_until_unsubscribed() {
    let mut link = None;
    let mut fx = setup_away_via(build_synthetic_claude_history("harbour", 1, TURNS), |home| {
        let url = home.loopback_ws_url();
        let target = url
            .strip_prefix("ws://")
            .and_then(|addr| addr.strip_suffix("/sync"))
            .and_then(|addr| addr.parse().ok())
            .expect("home loopback address");
        let proxy = LinkProxy::start(ProxyConfig::for_target(target, ProfileName::Clean.profile())).expect("test link");
        let endpoint = format!("ws://{}/sync", proxy.local_addr());
        link = Some(proxy);
        endpoint
    });
    let link = link.expect("subscriber link");
    read_older_message(&mut fx, 2);
    let shown = visible_history(&mut fx);
    assert!(!shown.is_empty(), "expected visible lines in the older page");
    // A second view saw identical text, but never painted the retained page.
    let mut other = ConversationView::new(0);
    let mut copy = snapshot(&fx);
    let page = Arc::new(copy.history_document.as_deref().expect("older page").clone());
    copy.history_document = Some(Arc::clone(&page));
    other.note_painted_history(fx.app.sync.subscriber().expect("subscriber"), Some(&copy), &page);

    interrupt(&fx, &link);
    assert!(snapshot(&fx).history_document.is_some());
    for _ in 0..5 {
        assert_eq!(visible_history(&mut fx), shown, "offline frame replaced the page");
    }

    edit_draft_during_break(&mut fx);
    let tabs = fx
        .app
        .panel_snapshot(fx.mirror_id, fx.ctx.content_rect())
        .expect("visible panel");
    assert_eq!(tabs.view_toggle, Some((horizon_core::PanelView::Conversation, None)));
    let sub = fx.app.sync.subscriber().expect("subscriber");
    assert!(
        view(&fx)
            .disconnected_history(sub, "home-paging", "another-panel")
            .is_none()
    );
    assert!(other.disconnected_history(sub, "home-paging", "p-mirror-1").is_none());
    sub.set_conversation_subscriptions(Vec::new());
    assert!(sub.remote_conversation("home-paging", "p-mirror-1").is_none());
    assert_eq!(visible_history(&mut fx), Vec::<String>::new());
}
