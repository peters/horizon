//! A message that the person sends at the live end while the view waits for the page of its
//! message (`CONV-316`). Its result can come before the page or after it.

use std::time::Duration;

use horizon_core::sync::SyncSubmitResult;
use horizon_netsim::{LinkProxy, ProfileName};

use super::super::AwayMirrorFixture;
use super::live_end::{
    Input, Place, assert_at_message, composer, frame, give_result, return_is_active, returning, send_without_result,
    type_and_send,
};
use super::{step_until, view, wheel};
use crate::conversation_view::RemoteRestoreState;

fn sent_while_it_waits() -> (AwayMirrorFixture, LinkProxy, RemoteRestoreState) {
    let (mut fx, link) = returning(Place::WaitsForPage, Some(Input::Send));
    let restore = view(&fx).paging_state().remote_restore.expect("return");
    send_without_result(&mut fx);
    assert!(return_is_active(&fx), "no result, no change");
    (fx, link, restore)
}

fn let_the_page_in(fx: &mut AwayMirrorFixture, link: &LinkProxy) {
    link.set_profile(ProfileName::Clean.profile());
    let _ = step_until(fx, Duration::from_millis(1500), |_| false);
}

fn finish_the_return(fx: &mut AwayMirrorFixture, link: &LinkProxy, restore: &RemoteRestoreState, what: &str) {
    link.set_profile(ProfileName::Clean.profile());
    let done = step_until(fx, Duration::from_secs(20), |fx| !return_is_active(fx));
    assert!(done, "{what}: the return must complete");
    assert_at_message(fx, &restore.position, restore.place, what);
}

fn assert_stays_at_the_end(fx: &mut AwayMirrorFixture, link: &LinkProxy, what: &str) {
    for _ in 0..60 {
        frame(fx, Vec::new());
    }
    assert!(!return_is_active(fx), "{what}: the return is still active");
    let_the_page_in(fx, link);
    assert!(view(fx).is_following_tail(), "{what}");
}

/// The scroll of the return is not a movement of the person, so the message still wins.
#[test]
fn sync_away_a_delivery_after_the_return_brings_the_view_to_the_end() {
    let (mut fx, link, restore) = sent_while_it_waits();
    finish_the_return(&mut fx, &link, &restore, "before the delivery");
    give_result(&mut fx, &SyncSubmitResult::Delivered);
    assert_stays_at_the_end(&mut fx, &link, "after the delivery");
}

#[test]
fn sync_away_a_message_in_two_inputs_ends_a_return_that_waits_for_its_page() {
    let (mut fx, link, _) = sent_while_it_waits();
    give_result(&mut fx, &SyncSubmitResult::TwoInputs);
    assert_eq!(composer(&mut fx).submit_error(), None);
    assert_stays_at_the_end(&mut fx, &link, "a home that cannot submit the message");

    // The mirror does not know that the program takes a paste.
    let (mut fx, link) = returning(Place::WaitsForPage, None);
    type_and_send(&mut fx);
    assert!(composer(&mut fx).deliveries.oldest_one_input().is_none());
    assert_stays_at_the_end(&mut fx, &link, "a program without a paste");
}

#[test]
fn sync_away_a_message_that_did_not_go_out_leaves_the_return_active() {
    for result in [
        SyncSubmitResult::NotTyped("busy".into()),
        SyncSubmitResult::NotSubmitted("busy".into()),
        SyncSubmitResult::Unknown,
    ] {
        let (mut fx, link, restore) = sent_while_it_waits();
        give_result(&mut fx, &result);
        frame(&mut fx, Vec::new());
        assert!(return_is_active(&fx), "{result:?}");
        finish_the_return(&mut fx, &link, &restore, &format!("{result:?}"));
    }
}

/// The place that the person chose after the Send wins over the return and over the message.
#[test]
fn sync_away_a_scroll_after_the_send_keeps_the_view_with_the_person() {
    let (mut fx, link, _) = sent_while_it_waits();
    wheel(&mut fx, 160.0, 2);
    let at_rest = step_until(&mut fx, Duration::from_secs(5), |fx| {
        !fx.ctx.input(egui::InputState::is_scrolling) && view(fx).paging_state().remote_reading.is_some()
    });
    assert!(at_rest && !return_is_active(&fx) && !view(&fx).is_following_tail());
    let put = view(&fx)
        .paging_state()
        .remote_reading
        .expect("the place of the person");
    give_result(&mut fx, &SyncSubmitResult::Delivered);
    let_the_page_in(&mut fx, &link);
    assert_at_message(&fx, &put.position, put.place, "after the delivery");
}
