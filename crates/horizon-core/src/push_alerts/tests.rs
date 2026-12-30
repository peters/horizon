use super::*;

fn prompt(id: &str, panel: &str) -> PromptInput {
    PromptInput {
        prompt_id: id.to_owned(),
        panel_id: panel.to_owned(),
        panel_label: "Agent One".to_owned(),
        workspace_label: Some("Main".to_owned()),
        kind: PromptKindLabel::Question,
        question: None,
    }
}

#[test]
fn delay_cancels_quick_answers_and_sends_once_after_20s() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    assert!(sched.record_prompt(prompt("p1", "a1"), 1000, away).expect("record"));
    assert!(!sched.record_prompt(prompt("p1", "a1"), 1005, away).expect("dedupe"));
    assert!(sched.poll(1019, away).is_empty());
    assert!(sched.resolve_prompt("p1", 1019).is_empty());
    assert!(sched.poll(1050, away).is_empty());
    assert_eq!(sched.unhandled_count(), 0);

    sched.record_prompt(prompt("p2", "a1"), 2000, away).expect("record");
    assert!(sched.poll(2019, away).is_empty());
    let sent = sched.poll(2020, away);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].sound);
    assert!(!sent[0].remove);
    assert_eq!(sent[0].badge, 1);
    assert!(sched.poll(2100, away).is_empty());
}

#[test]
fn presence_defers_without_dropping_and_releases_once_inactive() {
    let mut sched = PushAlertScheduler::new();
    let fg = Presence {
        app_foreground_connected: true,
        last_local_input_at: None,
    };
    sched.record_prompt(prompt("p1", "a1"), 1000, fg).expect("record");
    assert!(sched.poll(1060, fg).is_empty());
    assert_eq!(sched.unhandled_count(), 1);

    let local = Presence {
        app_foreground_connected: false,
        last_local_input_at: Some(1100),
    };
    assert!(sched.poll(1219, local).is_empty());
    assert!(sched.poll(1220, local).is_empty());
    assert!(sched.poll(1229, local).is_empty());
    let sent = sched.poll(1230, local);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].badge, 1);
}

#[test]
fn sound_mutes_inside_five_minutes_and_resumes_after() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    sched.record_prompt(prompt("p1", "a1"), 1000, away).expect("p1");
    let first = sched.poll(1020, away);
    assert!(first[0].sound);

    sched.record_prompt(prompt("p2", "a2"), 1100, away).expect("p2");
    let second = sched.poll(1120, away);
    assert!(!second[0].sound);
    assert_eq!(second[0].badge, 2);

    sched.record_prompt(prompt("p3", "a3"), 1300, away).expect("p3");
    let third = sched.poll(1320, away);
    assert!(third[0].sound);
    assert_eq!(third[0].badge, 3);
}

#[test]
fn alert_cap_bundles_digest_without_dropping_and_clears_stay_separate() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    for idx in 0..ALERTS_PER_HOUR {
        let t = 10_000 + u64::try_from(idx).expect("idx") * 10;
        sched
            .record_prompt(prompt(&format!("p{idx}"), &format!("a{idx}")), t, away)
            .expect("record");
        let sent = sched.poll(t + ALERT_DELAY_SECS, away);
        assert_eq!(sent.len(), 1);
    }

    // Two more prompts exceed 12/hour: deferred, never dropped.
    sched.record_prompt(prompt("p12", "a12"), 10_200, away).expect("p12");
    sched.record_prompt(prompt("p13", "a13"), 10_205, away).expect("p13");
    assert!(sched.poll(10_250, away).is_empty());
    assert_eq!(sched.unhandled_count(), 14);

    // Silent clear/badge updates still work under the separate 60/hour ceiling.
    // Unnotified p12/p13 are not included in outbound push badge counts yet.
    let clears = sched.resolve_prompt("p0", 10_260);
    assert_eq!(clears.len(), 1);
    assert!(clears[0].remove);
    assert_eq!(clears[0].badge, 11);

    // Once the earliest alert ages out of the 1-hour window, one digest carries both waiting prompts.
    let digest = sched.poll(10_020 + RATE_WINDOW_SECS, away);
    assert_eq!(digest.len(), 1);
    assert_eq!(digest[0].digest_count, 2);
    assert_eq!(digest[0].prompt_label, "Multiple prompts waiting");
    assert_eq!(digest[0].badge, 13);
    // panel_unhandled_count reports only the named panel (p12 on a12), not the total across panels.
    assert_eq!(digest[0].panel_unhandled_count, 1);

    // Resolving p12 updates the badge while keeping the digest banner until p13 resolves.
    let first_digest_clear = sched.resolve_prompt("p12", 10_021 + RATE_WINDOW_SECS);
    assert_eq!(first_digest_clear.len(), 1);
    assert!(first_digest_clear[0].panel_collapse_id.is_none());
    assert_ne!(first_digest_clear[0].panel_collapse_id, digest[0].panel_collapse_id);
    assert_eq!(first_digest_clear[0].badge, 12);

    // Resolving the last digest prompt emits a clear matching the digest's collapse key.
    let last_digest_clear = sched.resolve_prompt("p13", 10_022 + RATE_WINDOW_SECS);
    assert_eq!(last_digest_clear.len(), 1);
    assert_eq!(last_digest_clear[0].panel_collapse_id, digest[0].panel_collapse_id);
    assert_eq!(last_digest_clear[0].panel_unhandled_count, 0);
    assert_eq!(last_digest_clear[0].badge, 11);
}

#[test]
fn unsent_prompt_is_excluded_from_push_badge_and_panel_count() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    sched.record_prompt(prompt("p1", "a1"), 1000, away).expect("p1");
    sched.record_prompt(prompt("p2", "a1"), 1015, away).expect("p2");

    // At t=1020 only p1 is due; p2 is still inside its 20s settle delay.
    let sent = sched.poll(1020, away);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].badge, 1);
    assert_eq!(sent[0].panel_unhandled_count, 1);

    // Resolving unsent p2 needs no clear and leaves p1's badge at 1.
    assert!(sched.resolve_prompt("p2", 1030).is_empty());
    assert_eq!(sched.unhandled_count(), 1);

    // Resolving notified p1 emits a clear dropping badge and panel count to 0.
    let clears = sched.resolve_prompt("p1", 1040);
    assert_eq!(clears.len(), 1);
    assert!(clears[0].remove);
    assert_eq!(clears[0].badge, 0);
    assert_eq!(clears[0].panel_unhandled_count, 0);
}

#[test]
fn snooze_scopes_wake_and_expiry_renotify_and_persist_across_reload() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    sched.record_prompt(prompt("p1", "a1"), 1000, away).expect("p1");
    sched.record_prompt(prompt("p2", "a2"), 1000, away).expect("p2");
    assert_eq!(sched.poll(1020, away).len(), 2);

    let until = sched
        .snooze_preset(&SnoozeScope::Prompt("p1".to_owned()), SnoozePreset::Minutes15, 1030)
        .expect("snooze prompt");
    let reloaded_json = serde_json::to_string(&sched.snapshot()).expect("serialize");
    let mut reloaded = PushAlertScheduler::from_snapshot(serde_json::from_str(&reloaded_json).expect("deserialize"));
    assert_eq!(reloaded.unhandled_count(), 2);
    assert!(reloaded.poll(until - 1, away).is_empty());

    // Snooze expiry increments alert_generation and sends a fresh alert.
    let expired = reloaded.poll(until, away);
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].badge, 2);

    // Panel and home snooze suppress and Wake resumes immediately.
    reloaded
        .snooze_preset(&SnoozeScope::Home, SnoozePreset::Hour1, 2000)
        .expect("snooze home");
    assert!(reloaded.poll(2500, away).is_empty());
    assert!(reloaded.wake(&SnoozeScope::Home, 2500));
    assert_eq!(reloaded.poll(2500, away).len(), 2);

    // Explicit mark_handled removes the item and emits a clear update.
    let handled = reloaded.mark_handled("p1", 2600);
    assert_eq!(handled.len(), 1);
    assert!(handled[0].remove);
    assert_eq!(handled[0].badge, 1);
    assert_eq!(reloaded.unhandled_count(), 1);
}

#[test]
fn validates_bounds_sanitizes_labels_and_refuses_eviction() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    assert_eq!(
        sched.snooze_until(&SnoozeScope::Home, 1000, 1000),
        Err(PushAlertError::InvalidSnoozeTime)
    );
    assert_eq!(
        sched.snooze_until(&SnoozeScope::Home, 1000 + MAX_SNOOZE_SECS + 1, 1000),
        Err(PushAlertError::InvalidSnoozeTime)
    );

    let dirty = PromptInput {
        prompt_id: "p-dirty".to_owned(),
        panel_id: "panel-1".to_owned(),
        panel_label: "  Hello\n\x07\tworld   ".to_owned() + &"x".repeat(80),
        workspace_label: Some("\x1b[31mws\nname".to_owned()),
        kind: PromptKindLabel::Permission,
        question: None,
    };
    sched.record_prompt(dirty, 1000, away).expect("dirty ok");
    let item = sched.unhandled_items()[0];
    assert_eq!(item.panel_label.chars().count(), MAX_LABEL_CHARS);
    assert!(!item.panel_label.contains('\n') && !item.panel_label.contains('\x07'));
    assert_eq!(item.workspace_label.as_deref(), Some("[31mws name"));

    for idx in 1..MAX_UNHANDLED {
        sched
            .record_prompt(prompt(&format!("fill-{idx}"), "p"), 1000, away)
            .expect("fill");
    }
    assert_eq!(
        sched.record_prompt(prompt("overflow", "p"), 1000, away),
        Err(PushAlertError::QueueFull)
    );
    assert_eq!(sched.unhandled_count(), MAX_UNHANDLED);
}

#[test]
fn pending_clears_coalesce_per_panel_and_stay_bounded() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    // Unnotified prompts answered quickly do not emit clears or spend the clear budget.
    for idx in 0..70 {
        let id = format!("quiet-{idx}");
        sched.record_prompt(prompt(&id, "pq"), 900, away).expect("record");
        assert!(sched.resolve_prompt(&id, 905).is_empty());
    }
    for idx in 0..REMOVES_PER_HOUR {
        let id = format!("r-{idx}");
        let t = 1000 + u64::try_from(idx).expect("idx");
        sched.record_prompt(prompt(&id, "p0"), t, away).expect("record");
        let sent = sched.poll(t + ALERT_DELAY_SECS, away);
        if sent.is_empty() {
            // Rate cap on alerts after 12: force a notified generation for the clear-budget test.
            let mut snap = sched.snapshot();
            let entry = snap.unhandled.get_mut(&id).expect("item present");
            entry.notified_generation = Some(entry.alert_generation);
            entry.notified_single = true;
            sched = PushAlertScheduler::from_snapshot(snap);
        }
        assert_eq!(sched.resolve_prompt(&id, t + ALERT_DELAY_SECS).len(), 1);
    }
    // Further resolves of notified prompts coalesce to one pending clear per collapse key.
    for idx in 0..20 {
        let id = format!("c-{idx}");
        let panel = if idx % 2 == 0 { "pa" } else { "pb" };
        sched.record_prompt(prompt(&id, panel), 1200, away).expect("record");
        let mut snap = sched.snapshot();
        let entry = snap.unhandled.get_mut(&id).expect("item present");
        entry.notified_generation = Some(entry.alert_generation);
        entry.notified_single = true;
        sched = PushAlertScheduler::from_snapshot(snap);
        assert!(sched.resolve_prompt(&id, 1201).is_empty());
    }
    assert_eq!(sched.snapshot().pending_clears.len(), 2);

    // Across more than MAX_PENDING_CLEARS distinct panels, the buffer never exceeds the cap.
    for idx in 0..(MAX_PENDING_CLEARS + 20) {
        let id = format!("cap-{idx}");
        let panel = format!("panel-{idx}");
        sched.record_prompt(prompt(&id, &panel), 1300, away).expect("record");
        let mut snap = sched.snapshot();
        let entry = snap.unhandled.get_mut(&id).expect("item present");
        entry.notified_generation = Some(entry.alert_generation);
        entry.notified_single = true;
        sched = PushAlertScheduler::from_snapshot(snap);
        assert!(sched.resolve_prompt(&id, 1301).is_empty());
    }
    assert_eq!(sched.snapshot().pending_clears.len(), MAX_PENDING_CLEARS);
}

#[test]
fn quiet_hours_defer_bundle_digest_and_let_longer_snooze_win() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    sched
        .set_quiet_hours(Some(QuietHours {
            enabled: true,
            start_minute: 22 * 60,
            end_minute: 7 * 60,
            timezone: "UTC".into(),
        }))
        .expect("valid quiet hours");

    let parse = |iso: &str| -> u64 {
        let ts: jiff::Timestamp = iso.parse().expect("iso");
        u64::try_from(ts.as_second()).expect("secs")
    };
    let during = parse("2026-06-01T23:00:00Z");
    let end = parse("2026-06-02T07:00:00Z");
    let after_snooze = parse("2026-06-02T08:00:00Z");

    // Two prompts enter during quiet hours; a third is snoozed past quiet-hours end.
    sched.record_prompt(prompt("q1", "a1"), during, away).expect("q1");
    sched.record_prompt(prompt("q2", "a2"), during + 60, away).expect("q2");
    sched.record_prompt(prompt("q3", "a3"), during + 120, away).expect("q3");
    sched
        .snooze_until(&SnoozeScope::Prompt("q3".into()), after_snooze, during + 120)
        .expect("snooze q3 past quiet end");

    // Wake inside quiet hours keeps q1 deferred until quiet hours end.
    sched
        .snooze_until(&SnoozeScope::Prompt("q1".into()), end - 300, during + 180)
        .expect("snooze q1");
    assert!(sched.wake(&SnoozeScope::Prompt("q1".into()), during + 200));
    assert!(sched.poll(during + 300, away).is_empty());
    assert!(sched.poll(end - 1, away).is_empty());
    assert_eq!(sched.unhandled_count(), 3);

    // At quiet-hours end, q1 and q2 release bundled into one digest; q3 stays snoozed.
    let digest = sched.poll(end, away);
    assert_eq!(digest.len(), 1);
    assert_eq!(digest[0].digest_count, 2);
    assert_eq!(digest[0].badge, 2);

    // Later snooze timestamp wins for q3.
    assert!(sched.poll(after_snooze - 1, away).is_empty());
    let late = sched.poll(after_snooze, away);
    assert_eq!(late.len(), 1);
    assert_eq!(late[0].badge, 3);
}

#[test]
fn clear_prompt_keeps_panel_banner_while_another_notified_prompt_remains_on_panel() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    sched.record_prompt(prompt("p1", "panel-a"), 1000, away).expect("p1");
    sched.record_prompt(prompt("p2", "panel-a"), 1000, away).expect("p2");
    let sent = sched.poll(1020, away);
    assert_eq!(sent.len(), 2);
    let expected_collapse = Some(hash16("panel:panel-a"));
    assert_eq!(sent[0].panel_collapse_id, expected_collapse);
    assert_eq!(sent[1].panel_collapse_id, expected_collapse);

    // Clearing p1 while p2 is still open & notified emits a silent badge update without panel_collapse_id.
    let first_clear = sched.resolve_prompt("p1", 1030);
    assert_eq!(first_clear.len(), 1);
    assert!(first_clear[0].remove);
    assert_eq!(first_clear[0].panel_collapse_id, None);
    assert_eq!(first_clear[0].badge, 1);
    assert_eq!(first_clear[0].panel_unhandled_count, 1);

    // Clearing the LAST notified prompt on panel-a targets panel:panel-a for banner removal.
    let last_clear = sched.mark_handled("p2", 1040);
    assert_eq!(last_clear.len(), 1);
    assert!(last_clear[0].remove);
    assert_eq!(last_clear[0].panel_collapse_id, expected_collapse);
    assert_eq!(last_clear[0].badge, 0);
    assert_eq!(last_clear[0].panel_unhandled_count, 0);
}

#[test]
fn expiring_prompt_snooze_does_not_bump_generation_while_outer_snooze_is_active() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    sched.record_prompt(prompt("p1", "panel-a"), 1000, away).expect("p1");
    let first = sched.poll(1020, away);
    assert_eq!(first.len(), 1);
    assert_eq!(sched.unhandled_items()[0].alert_generation, 1);

    // Prompt snooze expires at 1500; panel snooze lasts until 2000; home snooze lasts until 2500.
    sched
        .snooze_until(&SnoozeScope::Prompt("p1".into()), 1500, 1030)
        .expect("prompt snooze");
    sched
        .snooze_until(&SnoozeScope::Panel("panel-a".into()), 2000, 1030)
        .expect("panel snooze");
    sched.snooze_until(&SnoozeScope::Home, 2500, 1030).expect("home snooze");

    // Prompt snooze expires while panel + home snoozes remain active: generation stays 1 and eligible_at stays None.
    assert!(sched.poll(1500, away).is_empty());
    let item = sched.unhandled_items()[0];
    assert_eq!(item.alert_generation, 1);
    assert_eq!(item.eligible_at, None);

    // Panel snooze expires while home snooze remains active: generation still stays 1.
    assert!(sched.poll(2000, away).is_empty());
    let item = sched.unhandled_items()[0];
    assert_eq!(item.alert_generation, 1);
    assert_eq!(item.eligible_at, None);

    // Home snooze expires at 2500: generation increments once (1 -> 2) and re-alerts immediately.
    let re_alert = sched.poll(2500, away);
    assert_eq!(re_alert.len(), 1);
    assert_eq!(sched.unhandled_items()[0].alert_generation, 2);
}

#[test]
fn to_wire_state_populates_signing_identity_and_bounds_acked_request_ids() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    sched.record_prompt(prompt("p1", "panel-a"), 1000, away).expect("p1");
    let persisted = store::PersistedPushState::generate().expect("gen");
    let key_id = persisted.home_key_id_b64u();
    let pub_key = persisted.signing_public_key_b64u().expect("pub");
    let acked: Vec<String> = (0..(horizon_sync_protocol::MAX_PUSH_STATE_ITEMS + 5))
        .map(|i| format!("req-{i}"))
        .collect();
    let wire = sched.to_wire_state(
        "home-1",
        true,
        &["handled-1".into()],
        Some(PushHomeIdentity {
            home_key_id: &key_id,
            home_signing_public_key: &pub_key,
        }),
        &acked,
    );
    wire.validate().expect("valid wire state");
    assert_eq!(wire.home_key_id, key_id);
    assert_eq!(wire.home_signing_public_key, pub_key);
    assert_eq!(
        wire.acked_request_ids.len(),
        horizon_sync_protocol::MAX_PUSH_STATE_ITEMS
    );
    assert_eq!(wire.acked_request_ids.first().map(String::as_str), Some("req-5"));
    assert_eq!(wire.acked_request_ids.last().map(String::as_str), Some("req-260"));
}
