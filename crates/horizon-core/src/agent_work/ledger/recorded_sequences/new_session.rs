use serde_json::json;

use super::{HookEvent, TurnLedger, TurnState, apply_ev, ledger_in_state};

#[test]
fn codex_new_session_after_a_closed_turn_is_adopted() {
    // Shape from m6-codex.hooks.jsonl entries 0..=5 (/new without SessionEnd).
    let mut ledger = TurnLedger::default();
    let s1 = "01a25da4-0a94-73f1-8042-c669a64111f9";
    let t1 = "01a25da4-1a4f-7093-9fc6-e50ee8991218";
    let s2 = "01a25da4-6da3-7401-aca6-320e174f3924";
    let t2 = "01a25da4-ea2c-7613-97b9-fdb82c97801a";
    apply_ev(
        &mut ledger,
        100,
        json!({"session_id": s1, "hook_event_name": "SessionStart", "source": "startup"}),
    );
    apply_ev(
        &mut ledger,
        200,
        json!({"session_id": s1, "turn_id": t1, "hook_event_name": "UserPromptSubmit"}),
    );
    apply_ev(
        &mut ledger,
        300,
        json!({"session_id": s1, "turn_id": t1, "hook_event_name": "Stop", "stop_hook_active": false}),
    );
    let gen_before = ledger.generation;
    assert_eq!(
        (ledger.session_id.as_str(), ledger.state, ledger.turn_closed),
        (s1, TurnState::Finished, true)
    );

    let new_start: HookEvent =
        serde_json::from_value(json!({"session_id": s2, "hook_event_name": "SessionStart", "source": "startup"}))
            .expect("new session start");
    assert!(ledger.accepts_session(&new_start));
    ledger.apply(&new_start, 400);
    assert_eq!(
        (ledger.session_id.as_str(), ledger.state, ledger.generation),
        (s2, TurnState::Unknown, gen_before + 1)
    );

    apply_ev(
        &mut ledger,
        500,
        json!({"session_id": s2, "turn_id": t2, "hook_event_name": "UserPromptSubmit"}),
    );
    assert_eq!(
        (ledger.state, ledger.prompt_id.as_deref()),
        (TurnState::Working, Some(t2))
    );
    apply_ev(
        &mut ledger,
        600,
        json!({"session_id": s2, "turn_id": t2, "hook_event_name": "Stop", "stop_hook_active": false}),
    );
    assert_eq!(
        (
            ledger.session_id.as_str(),
            ledger.state,
            ledger.turn_closed,
            ledger.generation
        ),
        (s2, TurnState::Finished, true, gen_before + 1)
    );
}

#[test]
fn a_prompt_of_a_new_session_is_adopted_when_no_turn_is_open() {
    for state in [
        TurnState::Unknown,
        TurnState::Finished,
        TurnState::Interrupted,
        TurnState::Failed,
    ] {
        let mut ledger = ledger_in_state(state);
        let gen_before = ledger.generation;
        let prompt: HookEvent =
            serde_json::from_value(json!({"session_id": "s2", "turn_id": "t2", "hook_event_name": "UserPromptSubmit"}))
                .expect("prompt");
        assert!(ledger.accepts_session(&prompt), "must adopt in {state:?}");
        ledger.apply(&prompt, 100);
        assert_eq!(
            (
                ledger.session_id.as_str(),
                ledger.state,
                ledger.prompt_id.as_deref(),
                ledger.turn_closed,
                ledger.generation,
            ),
            ("s2", TurnState::Working, Some("t2"), false, gen_before + 1)
        );
    }

    // If a nested program took an idle panel's ledger and finished, the panel's next prompt takes it back.
    let mut ledger = ledger_in_state(TurnState::Finished);
    apply_ev(
        &mut ledger,
        100,
        json!({"session_id": "nested", "turn_id": "tn", "hook_event_name": "UserPromptSubmit"}),
    );
    apply_ev(
        &mut ledger,
        110,
        json!({"session_id": "nested", "turn_id": "tn", "hook_event_name": "Stop"}),
    );
    assert_eq!(ledger.session_id, "nested");
    apply_ev(
        &mut ledger,
        120,
        json!({"session_id": "s1", "turn_id": "p-back", "hook_event_name": "UserPromptSubmit"}),
    );
    assert_eq!(
        (ledger.session_id.as_str(), ledger.state, ledger.prompt_id.as_deref()),
        ("s1", TurnState::Working, Some("p-back"))
    );
}

#[test]
fn a_new_session_cannot_take_an_open_turn() {
    for open_state in [TurnState::Working, TurnState::Blocked] {
        let payloads = [
            json!({"session_id": "nested", "hook_event_name": "SessionStart", "source": "startup"}),
            json!({"session_id": "nested", "hook_event_name": "SessionStart"}),
            json!({"session_id": "nested", "turn_id": "tn", "hook_event_name": "UserPromptSubmit"}),
            json!({"session_id": "nested", "turn_id": "p1", "hook_event_name": "Stop"}),
            json!({"session_id": "nested", "turn_id": "p1", "hook_event_name": "Interrupt"}),
            json!({"session_id": "nested", "hook_event_name": "SessionEnd", "reason": "other"}),
            json!({"session_id": "", "hook_event_name": "SessionStart", "source": "clear"}),
        ];
        for payload in payloads {
            let mut ledger = ledger_in_state(open_state);
            let before = ledger.clone();
            let ev: HookEvent = serde_json::from_value(payload).expect("event");
            assert!(
                !ledger.accepts_session(&ev),
                "must refuse {:?} in {open_state:?}",
                ev.hook_event_name
            );
            ledger.apply(&ev, 100);
            assert_eq!(ledger, before);
        }
    }

    // Empty session_id is rejected even when no turn is open; clear/compact/resume and ended_at still work.
    let idle = ledger_in_state(TurnState::Finished);
    let empty: HookEvent =
        serde_json::from_value(json!({"session_id": "", "hook_event_name": "SessionStart", "source": "startup"}))
            .expect("empty");
    assert!(!idle.accepts_session(&empty));

    for source in ["clear", "compact", "resume"] {
        let ev: HookEvent =
            serde_json::from_value(json!({"session_id": "s2", "hook_event_name": "SessionStart", "source": source}))
                .expect("rollover");
        assert!(
            ledger_in_state(TurnState::Working).accepts_session(&ev),
            "{source} rolls over"
        );
    }

    let mut ended_open = ledger_in_state(TurnState::Working);
    apply_ev(
        &mut ended_open,
        50,
        json!({"session_id": "s1", "hook_event_name": "SessionEnd", "reason": "other"}),
    );
    let startup: HookEvent =
        serde_json::from_value(json!({"session_id": "s2", "hook_event_name": "SessionStart", "source": "startup"}))
            .expect("startup");
    assert!(
        ended_open.accepts_session(&startup),
        "SessionStart accepted after SessionEnd"
    );
}
