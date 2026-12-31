use horizon_sync_protocol::{AgentModelCatalog, AgentModelOption, PanelKind as SyncPanelKind};

use super::*;

fn catalog(kind: SyncPanelKind, models: &[(&str, &str, &[&str])]) -> AgentModelCatalog {
    AgentModelCatalog {
        node_id: "home".into(),
        kind: kind as i32,
        models: models
            .iter()
            .map(|(id, label, efforts)| AgentModelOption {
                id: (*id).into(),
                label: (*label).into(),
                efforts: efforts.iter().map(|e| (*e).to_string()).collect(),
                ..AgentModelOption::default()
            })
            .collect(),
        fetched_at_ms: 1,
    }
}

fn sent_text(plan: &ModelSwitchPlan) -> Vec<String> {
    plan.steps
        .iter()
        .filter_map(|s| match s {
            SwitchStep::Send(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        })
        .collect()
}

fn confirmations(plan: &ModelSwitchPlan) -> Vec<(&'static str, String)> {
    plan.steps
        .iter()
        .filter_map(|s| match s {
            SwitchStep::Confirm(c) => Some((c.marker, c.value.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn claude_changes_model_then_effort_and_puts_its_settings_back() {
    let cat = catalog(SyncPanelKind::Claude, &[("sonnet", "Sonnet", &["low", "high"])]);
    let plan = plan_model_switch(SyncPanelKind::Claude, Some(&cat), "sonnet", "low").expect("plan");
    assert_eq!(
        sent_text(&plan),
        [
            "\u{15}",
            "/model sonnet",
            "\u{1b}",
            "\r",
            "\u{15}",
            "/effort low",
            "\u{1b}",
            "\r"
        ]
    );
    assert_eq!(
        confirmations(&plan),
        [("Set model to", "Sonnet".into()), ("Set effort level to", "low".into())]
    );
    assert!(plan.settings.is_some());
}

#[test]
fn claude_never_gets_two_escapes_inside_its_double_escape_window() {
    let cat = catalog(SyncPanelKind::Claude, &[("sonnet", "Sonnet", &["low", "high"])]);
    let window = Duration::from_millis(800);
    for effort in ["", "high"] {
        let plan = plan_model_switch(SyncPanelKind::Claude, Some(&cat), "sonnet", effort).expect("plan");
        // Only the planned pauses count: Claude Code can confirm the model at once.
        let mut since_escape: Option<Duration> = None;
        let mut escapes = 0;
        for step in &plan.steps {
            match step {
                SwitchStep::Pause(pause) => since_escape = since_escape.map(|passed| passed + *pause),
                SwitchStep::Send(bytes) if bytes == &[ESCAPE] => {
                    assert!(
                        since_escape.is_none_or(|passed| passed > window),
                        "Claude Code clears the command: {since_escape:?}"
                    );
                    since_escape = Some(Duration::ZERO);
                    escapes += 1;
                }
                SwitchStep::Send(_) | SwitchStep::Confirm(_) => {}
            }
        }
        assert_eq!(escapes, if effort.is_empty() { 1 } else { 2 });
    }
}

#[test]
fn codex_sends_one_session_command_and_waits_before_enter() {
    let cat = catalog(
        SyncPanelKind::Codex,
        &[("gpt-6.2-sol", "GPT-6.2-Sol", &["low", "xhigh"])],
    );
    let plan = plan_model_switch(SyncPanelKind::Codex, Some(&cat), "gpt-6.2-sol", "xhigh").expect("plan");
    assert_eq!(
        sent_text(&plan),
        ["\u{15}", "/model gpt-6.2-sol --reasoning=xhigh", "\r"]
    );
    assert!(plan.steps.contains(&SwitchStep::Pause(CODEX_ENTER_DELAY)));
    assert_eq!(confirmations(&plan), [("Model changed to", "gpt-6.2-sol".into())]);
    assert!(plan.settings.is_none());
}

#[test]
fn agy_names_the_model_and_level_in_one_id_and_confirms_by_label() {
    let cat = catalog(
        SyncPanelKind::Agy,
        &[
            ("gemini-4-neon", "Gemini 4 Neon", &["low", "high"]),
            ("orchestrator", "Orchestrator", &[]),
        ],
    );
    let plan = plan_model_switch(SyncPanelKind::Agy, Some(&cat), "gemini-4-neon", "high").expect("plan");
    assert_eq!(
        sent_text(&plan),
        ["\u{15}", "/model gemini-4-neon-high", "\u{1b}", "\r"]
    );
    assert_eq!(confirmations(&plan), [("Model set to", "Gemini 4 Neon".into())]);
    let without_level = plan_model_switch(SyncPanelKind::Agy, Some(&cat), "orchestrator", "").expect("plan");
    assert_eq!(sent_text(&without_level)[1], "/model orchestrator");
}

#[test]
fn pi_changes_model_then_thinking_and_resets_in_place_status_lines() {
    let cat = catalog(
        SyncPanelKind::Pi,
        &[
            (
                "demo-pool/sample-reasoner",
                "Sample Reasoner",
                &["off", "low", "high", "xhigh"],
            ),
            ("demo-pool/mini", "Mini", &["off"]),
        ],
    );
    let plan = plan_model_switch(SyncPanelKind::Pi, Some(&cat), "demo-pool/sample-reasoner", "xhigh").expect("plan");
    assert_eq!(
        sent_text(&plan),
        [
            "\u{15}",
            "/model demo-pool/sample-reasoner",
            "\u{1b}",
            "\r",
            "\u{15}",
            "/thinking xhigh",
            "\u{1b}",
            "\r"
        ]
    );
    assert_eq!(
        confirmations(&plan),
        [
            ("Model:", "sample-reasoner".into()),
            ("Thinking level:", "xhigh".into()),
        ]
    );
    assert!(plan.settings.is_none());

    let SwitchStep::Confirm(model_confirm) = &plan.steps[6] else {
        panic!("expected model confirmation");
    };
    assert_eq!(model_confirm.count(" Thinking level: low\n"), 0);
    assert_eq!(model_confirm.count(" Model: sample-reasoner\n"), 1);
    assert_eq!(
        model_confirm.count(" Model: sample-reasoner\n Thinking level: xhigh\n"),
        0
    );
    assert_eq!(
        model_confirm.tally(" No API key for demo-pool/sample-reasoner\n"),
        ScreenTally {
            confirmed: 0,
            rejected: 1,
        }
    );

    // A shorter bare model ID (`mini`) must not match a longer suffix (`sample-mini`).
    let mini_plan = plan_model_switch(SyncPanelKind::Pi, Some(&cat), "demo-pool/mini", "off").expect("mini plan");
    let SwitchStep::Confirm(mini_confirm) = &mini_plan.steps[6] else {
        panic!("expected mini model confirmation");
    };
    assert_eq!(mini_confirm.count(" Model: sample-mini\n"), 0);
    assert_eq!(mini_confirm.count(" Model: mini\n"), 1);

    let effort_only = plan_pi_effort_switch(Some(&cat), "demo-pool/sample-reasoner", "off").expect("pi effort switch");
    assert_eq!(sent_text(&effort_only), ["\u{15}", "/thinking off", "\u{1b}", "\r"]);
    assert_eq!(confirmations(&effort_only), [("Thinking level:", "off".into())]);
    let SwitchStep::Confirm(thinking_confirm) = &effort_only.steps[6] else {
        panic!("expected thinking confirmation");
    };
    assert_eq!(thinking_confirm.count(" Thinking level: off\n"), 1);
    assert_eq!(
        thinking_confirm.count("Prose saying Thinking level: off in middle\n"),
        0
    );
    assert_eq!(
        thinking_confirm.tally(" Unknown thinking level \"bad\". Available levels: off.\n"),
        ScreenTally {
            confirmed: 0,
            rejected: 1,
        }
    );

    // Switching thinking level from `xhigh` -> `high` in place must grow the tally from 0 -> 1.
    let xhigh_to_high =
        plan_pi_effort_switch(Some(&cat), "demo-pool/sample-reasoner", "high").expect("pi xhigh to high");
    let SwitchStep::Confirm(high_confirm) = &xhigh_to_high.steps[6] else {
        panic!("expected high thinking confirmation");
    };
    assert_eq!(high_confirm.count(" Thinking level: xhigh\n"), 0);
    assert_eq!(high_confirm.count(" Thinking level: high\n"), 1);
}

#[test]
fn a_model_or_level_outside_the_catalog_and_other_agents_are_refused() {
    let cat = catalog(SyncPanelKind::Codex, &[("gpt-6.2-sol", "GPT", &["low"])]);
    assert_eq!(
        plan_model_switch(SyncPanelKind::Codex, Some(&cat), "gpt-other", "low"),
        Err(SwitchRefusal::UnknownModel)
    );
    assert_eq!(
        plan_model_switch(SyncPanelKind::Codex, Some(&cat), "gpt-6.2-sol", "max"),
        Err(SwitchRefusal::UnknownEffort)
    );
    assert_eq!(
        plan_model_switch(SyncPanelKind::Claude, Some(&cat), "gpt-6.2-sol", "low"),
        Err(SwitchRefusal::UnknownModel)
    );
    assert_eq!(
        plan_model_switch(SyncPanelKind::Codex, None, "gpt-6.2-sol", "low"),
        Err(SwitchRefusal::UnknownModel)
    );
    assert_eq!(
        plan_model_switch(SyncPanelKind::OpenCode, Some(&cat), "gpt-6.2-sol", ""),
        Err(SwitchRefusal::UnsupportedAgent)
    );
}

#[test]
fn only_a_new_confirmation_line_counts() {
    let confirmation = confirmation("Set model to", "sonnet");
    let before = "  ⎿  Set model to Sonnet 5.5 and saved\n❯ /model sonnet\n";
    let after = format!("{before}  ⎿  Set model to Sonnet 5.5 and saved\n");
    assert_eq!(confirmation.count(before), 1);
    assert_eq!(confirmation.count(&after), 2);
    assert_eq!(confirmation.count("❯ Set model to haiku please"), 0);
}

/// The last `rows` lines of `transcript`, which is what a panel without scrollback shows.
fn screen(transcript: &[&str], rows: usize) -> String {
    transcript[transcript.len().saturating_sub(rows)..].join("\n")
}

#[test]
fn a_new_answer_counts_when_an_older_one_scrolls_out_of_a_short_screen() {
    let model = confirmation("Set model to", "Opus");
    let effort = confirmation("Set effort level to", "high");
    let turn = |level: &'static str| {
        [
            "❯ /model opus",
            "  ⎿  Set model to Opus 5.6 and saved",
            "❯ /effort",
            level,
        ]
    };
    let (max, high) = (
        "  ⎿  Set effort level to max (this session only)",
        "  ⎿  Set effort level to high (saved)",
    );
    let mut transcript: Vec<&str> = [high, max, high, max].into_iter().flat_map(turn).collect();
    let answers = turn(high);
    // A resize between the two reads changes how many older answers the screen shows.
    for (rows_before, rows_after) in [(4, 4), (8, 8), (12, 8), (16, 5), (8, 12)] {
        let before = model.count(&screen(&transcript, rows_before));
        transcript.push(answers[0]);
        assert_eq!(
            model.count(&screen(&transcript, rows_after)),
            before,
            "an echo is no answer"
        );
        transcript.push(answers[1]);
        assert!(
            model.count(&screen(&transcript, rows_after)) > before,
            "{rows_before} to {rows_after} rows"
        );

        let before = effort.count(&screen(&transcript, rows_before));
        transcript.push(answers[2]);
        assert_eq!(
            effort.count(&screen(&transcript, rows_after)),
            before,
            "an echo is no answer"
        );
        transcript.push(answers[3]);
        assert!(
            effort.count(&screen(&transcript, rows_after)) > before,
            "{rows_before} to {rows_after} rows"
        );
        transcript.truncate(16);
    }
}

/// Codex 0.179 names the model and the level in one line, and its last three answers fill a short screen.
#[test]
fn codex_level_change_counts_on_a_screen_that_older_changes_of_the_same_model_fill() {
    let cat = catalog(SyncPanelKind::Codex, &[("gpt-6", "GPT-6", &["low", "high", "xhigh"])]);
    let plan = plan_model_switch(SyncPanelKind::Codex, Some(&cat), "gpt-6", "low").expect("plan");
    let Some(SwitchStep::Confirm(low)) = plan.steps.last() else {
        panic!("the plan ends with a confirmation");
    };
    let line = |level: &str| format!("• Model changed to gpt-6 {level} for this\nsession only\n\n");
    let before = [line("low"), line("xhigh"), line("high")].concat();
    let after = [line("xhigh"), line("high"), line("low")].concat();
    assert_eq!(low.count(&before), 0);
    assert_eq!(low.count(&after), 1);
    assert_eq!(low.count("• Model changed to gpt-6 (High)"), 0);
    // A line that names no known level still confirms the model.
    assert_eq!(low.count("• Model changed to gpt-6"), 1);
    assert_eq!(low.count("• Model changed to gpt-6 for this session only"), 1);

    let any_level = plan_model_switch(SyncPanelKind::Codex, Some(&cat), "gpt-6", "").expect("plan");
    let Some(SwitchStep::Confirm(any_level)) = any_level.steps.last() else {
        panic!("the plan ends with a confirmation");
    };
    assert_eq!(any_level.count("• Model changed to gpt-6 high"), 1);
}

/// The screen of Claude Code 2.1.337 in a conversation with a prompt cache, after `/model sonnet` and Enter.
const CLAUDE_SWITCH_SCREEN: &str = "❯ /model sonnet\n\
─────────────────────────────────────────\n\
  Switch model?\n\
  Your next response will be slower and use more tokens\n\
  This conversation is cached for the current model. Switching to Sonnet 5.5 means the full history gets re-read.\n\
  ❯ 1. Yes, switch to Sonnet 5.5\n\
    2. No, go back\n\
  Enter to confirm · Esc to cancel\n";

fn claude_model_confirmation(model: &str) -> Confirmation {
    let cat = catalog(
        SyncPanelKind::Claude,
        &[("sonnet", "Sonnet", &[]), ("opus", "Opus", &[])],
    );
    let plan = plan_model_switch(SyncPanelKind::Claude, Some(&cat), model, "").expect("plan");
    plan.steps
        .into_iter()
        .find_map(|step| match step {
            SwitchStep::Confirm(confirmation) => Some(confirmation),
            _ => None,
        })
        .expect("a confirmation")
}

#[test]
fn claude_switch_question_is_accepted_only_for_the_requested_model() {
    assert_eq!(
        claude_model_confirmation("sonnet").question_keys(CLAUDE_SWITCH_SCREEN),
        Some(&b"\r"[..])
    );
    assert_eq!(
        claude_model_confirmation("opus").question_keys(CLAUDE_SWITCH_SCREEN),
        None
    );
    assert_eq!(
        claude_model_confirmation("sonnet").question_keys("❯ /model sonnet\n  ⎿  Set model to Sonnet 5.5\n"),
        None
    );
}

/// Claude Code 2.1.337 takes the full ID from its own catalog and answers with the catalog name.
#[test]
fn claude_full_model_id_is_typed_and_confirmed_by_its_catalog_name() {
    let cat = catalog(
        SyncPanelKind::Claude,
        &[
            ("claude-opus-4-6", "Opus 4.6", &["high"]),
            ("claude-opus-4", "Opus 4", &[]),
        ],
    );
    let plan = plan_model_switch(SyncPanelKind::Claude, Some(&cat), "claude-opus-4-6", "").expect("plan");
    assert!(sent_text(&plan).contains(&"/model claude-opus-4-6".to_string()));
    let confirmation = plan
        .steps
        .into_iter()
        .find_map(|step| match step {
            SwitchStep::Confirm(confirmation) => Some(confirmation),
            _ => None,
        })
        .expect("a confirmation");
    assert_eq!(confirmation.value, "Opus 4.6");
    let question = "  Switch model?\n  ❯ 1. Yes, switch to Opus 4.6\n    2. No, go back\n";
    assert_eq!(confirmation.question_keys(question), Some(&b"\r"[..]));
    let answer = "❯ /model claude-opus-4-6\n  ⎿  Set model to Opus 4.6 and saved as your default for new sessions\n";
    assert_eq!(confirmation.count(answer), 1);

    let shorter = plan_model_switch(SyncPanelKind::Claude, Some(&cat), "claude-opus-4", "").expect("plan");
    let SwitchStep::Confirm(shorter) = shorter
        .steps
        .into_iter()
        .find(|s| matches!(s, SwitchStep::Confirm(_)))
        .expect("step")
    else {
        unreachable!("filtered to a confirmation");
    };
    assert_eq!(shorter.count(answer), 0, "Opus 4 must not take the answer for Opus 4.6");
    assert_eq!(shorter.question_keys(question), None);
}

#[test]
fn a_value_counts_only_as_a_whole_name() {
    let opus = confirmation("Set model to", "Opus 5");
    assert_eq!(opus.count("  ⎿  Set model to Opus 5.5 and saved"), 0);
    assert_eq!(opus.count("  ⎿  Set model to Opus 5 and saved"), 1);
    assert_eq!(opus.count("  ⎿  Set model to Opus 5."), 1);
    assert_eq!(opus.count("  ⎿  Set model to Opus 5"), 1);
    let codex = confirmation("Model changed to", "gpt-6");
    assert_eq!(codex.count("• Model changed to gpt-6-mini high"), 0);
    assert_eq!(codex.count("• Model changed to gpt-6 high"), 1);
}

#[test]
fn claude_kept_model_line_counts_as_a_new_rejection() {
    let confirmation = claude_model_confirmation("sonnet");
    let before = "❯ /model opus\n  ⎿  Kept model as Fable 5.2\n";
    let after = format!("{before}❯ /model sonnet\n  ⎿  Kept model as Fable 5.2\n");
    assert_eq!(
        confirmation.tally(before),
        ScreenTally {
            confirmed: 0,
            rejected: 1
        }
    );
    assert_eq!(
        confirmation.tally(&after),
        ScreenTally {
            confirmed: 0,
            rejected: 2
        }
    );
    let accepted = format!("{after}❯ /model sonnet\n  ⎿  Set model to Sonnet 5.5 and saved as your default\n");
    assert_eq!(
        confirmation.tally(&accepted),
        ScreenTally {
            confirmed: 1,
            rejected: 0
        }
    );
}

#[test]
fn settings_go_back_byte_for_byte_when_only_model_keys_changed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.json");
    let original = "{\n  \"zeta\": 1,\n  \"model\": \"opus\",\n  \"alpha\": true\n}\n";
    fs::write(&path, original).expect("write");
    let saved = AgentSettingsFile::new(path.clone(), CLAUDE_SETTINGS_KEYS)
        .capture()
        .expect("capture");
    fs::write(
        &path,
        "{\"zeta\":1,\"model\":\"sonnet\",\"alpha\":true,\"modelSettings\":{}}",
    )
    .expect("agent write");
    saved.restore().expect("restore");
    assert_eq!(fs::read_to_string(&path).expect("read"), original);
}

#[test]
fn settings_keep_a_concurrent_change_and_restore_only_the_model_keys() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.json");
    fs::write(&path, "{\"model\":\"opus\",\"theme\":\"dark\"}").expect("write");
    let saved = AgentSettingsFile::new(path.clone(), CLAUDE_SETTINGS_KEYS)
        .capture()
        .expect("capture");
    fs::write(
        &path,
        "{\"model\":\"sonnet\",\"effortLevel\":\"low\",\"theme\":\"light\"}",
    )
    .expect("change");
    saved.restore().expect("restore");
    let value: Value = serde_json::from_slice(&fs::read(&path).expect("read")).expect("json");
    assert_eq!(value["model"], "opus");
    assert_eq!(value["theme"], "light");
    assert!(value.get("effortLevel").is_none());
}

#[test]
fn an_unreadable_settings_file_refuses_the_capture_and_a_missing_one_is_removed_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("settings.json");
    fs::write(&path, "not json").expect("write");
    assert!(
        AgentSettingsFile::new(path.clone(), AGY_SETTINGS_KEYS)
            .capture()
            .is_err()
    );
    fs::remove_file(&path).expect("remove");
    let saved = AgentSettingsFile::new(path.clone(), AGY_SETTINGS_KEYS)
        .capture()
        .expect("capture");
    fs::write(&path, "{\"model\":\"Gemini 4 Neon (High)\"}").expect("agent write");
    saved.restore().expect("restore");
    assert!(!path.exists());
}

#[test]
fn confirmation_handles_non_ascii_case_folding_and_bounds_absurd_lines() {
    let unicode = Confirmation {
        question: Some(CLAUDE_SWITCH_QUESTION),
        rejection: Some(CLAUDE_KEPT_MODEL),
        ..confirmation("Set model to", "İstambul ⚡\u{fe0f} Café")
    };
    let screen = "  Switch model?\n  ❯ 1. Yes, switch to i\u{0307}stambul ⚡\u{fe0f} café\n  ⎿  Set model to İstambul ⚡\u{fe0f} Café and saved\n";
    assert_eq!(unicode.count(screen), 1);
    assert_eq!(unicode.question_keys(screen), Some(&b"\r"[..]));
    assert_eq!(unicode.count("  ⎿  Set model to İstambul ⚡\u{fe0f} Café.5"), 0);

    let huge_line = format!("  ⎿  Set model to {} İstambul ⚡\u{fe0f} Café", "é".repeat(10_000));
    assert_eq!(unicode.count(&huge_line), 0);
    let huge_value = confirmation("Set model to", &"İ⚡".repeat(5_000));
    assert_eq!(huge_value.value.chars().count(), MAX_CONFIRMATION_VALUE_CHARS);
    assert_eq!(huge_value.count("  ⎿  Set model to other"), 0);
}
