//! Whose presence holds an alert, and when the alert goes out after that device went away.

use serde::Deserialize;

use super::*;

const OPENED: u64 = 1_000;
const NO_ALERT: [u64; 0] = [];

/// Runs the engine one time for each second with one question that stays open, and gives the seconds
/// after the question when an alert went out.
fn alert_seconds(engine_owner: Option<&str>, last: u64, present: impl Fn(u64) -> Vec<&'static str>) -> Vec<u64> {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join(PUSH_ALERTS_FILENAME);
    let bc = MockBroadcaster::new(&[]);
    let tx = MockTransport::new();
    let stop = AtomicBool::new(false);
    let mut engine = RuntimeEngine::load_or_init(path, "home-1".into(), bc.clone(), tx.clone()).expect("init");
    engine.handle_register(sample_register(None), OWNER);
    if let Some(target) = engine.persisted.target.as_mut() {
        target.owner_device_id = engine_owner.map(str::to_owned);
    }
    let mut sent_at = Vec::new();
    for second in 0..=last {
        bc.set_present(&present(second));
        let before = tx.sent_count();
        let prompts = Some(vec![sample_prompt("p1", "panel-1")]);
        engine.step(OPENED + second, None, prompts, Vec::new(), &stop);
        sent_at.extend(std::iter::repeat_n(second, tx.sent_count() - before));
    }
    sent_at
}

#[test]
fn only_the_owner_of_the_target_holds_an_alert() {
    assert_eq!(alert_seconds(Some(OWNER), 4_000, |_| vec![OTHER]), [20]);
    assert_eq!(alert_seconds(Some(OWNER), 4_000, |_| vec![OWNER, OTHER]), NO_ALERT);
}

#[test]
fn a_target_without_an_owner_keeps_the_rule_for_each_away_device() {
    assert_eq!(alert_seconds(None, 4_000, |_| vec![OTHER]), NO_ALERT);
    assert_eq!(alert_seconds(None, 4_000, |_| vec![]), [20]);
}

#[test]
fn an_alert_goes_out_soon_after_the_owner_went_away() {
    // The hub keeps a session that died without a close for 25 s, here from 2 s after the question.
    let gone_after = |gone: u64| {
        alert_seconds(
            Some(OWNER),
            4_000,
            move |now| if now < gone { vec![OWNER] } else { vec![] },
        )
    };
    assert_eq!(gone_after(27), [37]);
    assert_eq!(gone_after(3), [20], "never before 20 s after the question");
    assert_eq!(gone_after(10), [20]);
    assert_eq!(gone_after(600), [610]);
}

#[test]
fn a_short_drop_of_the_owner_gives_no_alert_and_a_later_end_gives_one() {
    let short_drops = |now: u64| (100..105).contains(&now) || (110..119).contains(&now);
    let present = move |now: u64| if short_drops(now) { vec![] } else { vec![OWNER] };
    assert_eq!(alert_seconds(Some(OWNER), 4_000, present), NO_ALERT);

    let away_later = move |now: u64| if now >= 200 { vec![] } else { present(now) };
    assert_eq!(alert_seconds(Some(OWNER), 4_000, away_later), [210]);

    let back_after_alert = move |now: u64| if now >= 300 { vec![OWNER] } else { away_later(now) };
    let gone_again = move |now: u64| if now >= 400 { vec![] } else { back_after_alert(now) };
    assert_eq!(
        alert_seconds(Some(OWNER), 4_000, gone_again),
        [210],
        "one alert for one question"
    );
}

#[test]
fn a_new_registration_moves_the_owner_and_keeps_waiting_deliveries() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join(PUSH_ALERTS_FILENAME);
    let mut engine = RuntimeEngine::load_or_init(
        path.clone(),
        "home-1".into(),
        MockBroadcaster::new(&[]),
        MockTransport::new(),
    )
    .expect("init");
    let register = sample_register(None);
    engine.handle_register(register.clone(), OTHER);
    let waiting = PendingDelivery {
        push_id: [1; 16],
        body: b"{}".to_vec(),
        next_attempt_at: 5_000,
        attempts: 1,
    };
    assert!(engine.persisted.enqueue_delivery(waiting));

    engine.handle_register(register, OWNER);
    assert_eq!(engine.persisted.pending_deliveries.len(), 1);
    engine.persist_if_dirty();
    let stored = PersistedPushState::load(&path).expect("load").expect("present");
    assert_eq!(
        stored.target.and_then(|target| target.owner_device_id).as_deref(),
        Some(OWNER)
    );

    engine.handle_register(sample_register(None), OWNER);
    assert_eq!(engine.persisted.pending_deliveries.len(), 0, "another sealing key");
}

/// `PushTarget` of the versions before the owner.
#[derive(Deserialize)]
struct EarlierTarget {
    relay_url: String,
    relay_device_id: String,
    sealing_public_key: [u8; 32],
    home_id: String,
}

#[test]
fn stores_load_across_versions_without_a_new_signing_identity() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join(PUSH_ALERTS_FILENAME);
    let state = PersistedPushState::generate().expect("generate");
    let mut json = serde_json::to_value(&state).expect("json");
    json["target"] = serde_json::json!({
        "relay_url": "https://relay.example",
        "relay_device_id": "dev_1",
        "sealing_public_key": vec![7; 32],
        "home_id": "home-id-1",
    });
    std::fs::write(&path, serde_json::to_vec(&json).expect("bytes")).expect("write");

    let mut engine = RuntimeEngine::load_or_init(
        path.clone(),
        "home-1".into(),
        MockBroadcaster::new(&[]),
        MockTransport::new(),
    )
    .expect("load earlier store");
    assert_eq!(engine.persisted.signing_seed, state.signing_seed);
    let target = engine.persisted.target.as_ref().expect("target");
    assert_eq!(target.owner_device_id, None);
    assert_eq!(serde_json::to_value(target).expect("json"), json["target"]);

    engine.handle_register(sample_register(None), OWNER);
    engine.persist_if_dirty();
    let bytes = std::fs::read(&path).expect("read");
    let written: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(written["target"]["owner_device_id"], OWNER);
    let earlier: EarlierTarget = serde_json::from_value(written["target"].clone()).expect("earlier version loads");
    assert_eq!(earlier.relay_url, "https://relay.example");
    assert_eq!(earlier.relay_device_id, "dev_1");
    assert_eq!(earlier.sealing_public_key.len(), 32);
    assert_eq!(earlier.home_id, "home-id-1");
}
