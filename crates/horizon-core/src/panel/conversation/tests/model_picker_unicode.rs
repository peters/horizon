//! Unicode safety, non-ASCII label coverage, bound enforcement, and property
//! tests for [`crate::panel::conversation::model_picker`].

use std::time::Instant;

use horizon_conversation::{AgentInputField, AgentKind};
use horizon_sync_protocol::{AgentEffortOption, AgentModelCatalog, AgentModelOption, PanelKind as SyncPanelKind};
use proptest::prelude::*;

use crate::agent_work::AgentModelInUse;
use crate::panel::conversation::composer::PanelAgentState;
use crate::panel::conversation::model_picker::{
    MAX_CATALOG_LABEL_CHARS, MAX_MODEL_LABEL_MATCH_CHARS, ModelChangeState, ModelPickerRequest, ModelRowAction,
    ModelSelection, ModelSwitchDecision, ModelSwitchInput, ModelSwitchRefusal, chip_state, contains_whole_word,
    current_label, decide_model_switch, effective_selection, effort_choices, effort_for_model_change, effort_name,
    find_whole_token_end, main_models, match_current_label, model_switch_state_refusal,
    model_switch_step_state_allowed, more_models, option_name, plain_effort_name, row_action,
};
use crate::sync::SwitchStep;

fn ref_find_whole_end(haystack: &str, needle: &str, is_inner: impl Fn(char) -> bool) -> Option<usize> {
    let h: Vec<(usize, char)> = haystack.char_indices().collect();
    let n: Vec<char> = needle.chars().collect();
    if n.is_empty() || n.len() > h.len() {
        return None;
    }
    for start in 0..=(h.len() - n.len()) {
        if !(0..n.len()).all(|j| h[start + j].1 == n[j]) {
            continue;
        }
        let left_ok = start == 0 || !is_inner(h[start - 1].1);
        let end_char = start + n.len();
        let right_ok = end_char == h.len() || !is_inner(h[end_char].1);
        if left_ok && right_ok {
            return Some(if end_char == h.len() {
                haystack.len()
            } else {
                h[end_char].0
            });
        }
    }
    None
}

fn tricky_unicode_strategy(max_pieces: usize) -> impl Strategy<Value = String> {
    const PIECES: &[&str] = &[
        "",
        "a",
        "x",
        "y",
        "t",
        " ",
        "-",
        "_",
        ".",
        "!",
        "(",
        ")",
        "·",
        "é",
        "É",
        "ü",
        "ö",
        "ß",
        "İ",
        "i\u{0307}",
        "e\u{0301}",
        "\u{0301}",
        "⚡",
        "⚡\u{fe0f}",
        "✈\u{fe0f}",
        "👩\u{200d}🔬",
        "مرحبا",
        "שלום",
        "\u{202e}",
        "日本語",
        "fast",
        "! ",
        "!a",
    ];
    prop::collection::vec(prop::sample::select(PIECES), 0..=max_pieces).prop_map(|parts| parts.concat())
}

#[test]
fn reviewer_multibyte_inputs_never_panic_and_match_whole_words() {
    assert!(!contains_whole_word("⚡ fastest", "⚡ fast"));
    assert!(contains_whole_word("⚡ fast · other", "⚡ fast"));
    assert!(!contains_whole_word("xéy", "é"));
    assert!(!contains_whole_word("üéö", "é"));
    assert!(contains_whole_word("x é y", "é"));
    assert_eq!(find_whole_token_end("⚡ fastest", "⚡ fast"), None);
    assert_eq!(find_whole_token_end("xéy", "é"), None);
    assert_eq!(find_whole_token_end("(é) · high", "é"), Some(3));
    assert_eq!(find_whole_token_end("x! ! !", "! !"), Some(6));

    let cat = AgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Claude as i32,
        fetched_at_ms: 1,
        models: vec![AgentModelOption {
            id: "claude-opus-5-5".into(),
            label: "Opus 5.5".into(),
            efforts: vec!["fast".into(), "accent".into()],
            default_effort: "fast".into(),
            effort_options: vec![
                AgentEffortOption {
                    id: "fast".into(),
                    label: "⚡ Fast".into(),
                    badge: String::new(),
                    badge_warning: false,
                },
                AgentEffortOption {
                    id: "accent".into(),
                    label: "é".into(),
                    badge: String::new(),
                    badge_warning: false,
                },
            ],
            ..AgentModelOption::default()
        }],
    };
    assert_eq!(
        match_current_label(Some("Opus 5.5 · ⚡ fastest"), &cat),
        ModelSelection {
            model_id: Some("claude-opus-5-5".into()),
            effort: None,
        }
    );
    assert_eq!(
        match_current_label(Some("Opus 5.5 · ⚡ Fast"), &cat),
        ModelSelection {
            model_id: Some("claude-opus-5-5".into()),
            effort: Some("fast".into()),
        }
    );
    assert_eq!(
        match_current_label(Some("Opus 5.5 · xéy"), &cat),
        ModelSelection {
            model_id: Some("claude-opus-5-5".into()),
            effort: None,
        }
    );
    assert_eq!(
        match_current_label(Some("Opus 5.5 · é"), &cat),
        ModelSelection {
            model_id: Some("claude-opus-5-5".into()),
            effort: Some("accent".into()),
        }
    );
}

fn non_ascii_catalog() -> AgentModelCatalog {
    AgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Claude as i32,
        fetched_at_ms: 1,
        models: vec![
            AgentModelOption {
                id: "claude-opus-5-5".into(),
                label: "İstambul ⚡\u{fe0f} Café · مرحبا".into(),
                description: "Résumé e\u{0301}".into(),
                efforts: vec!["fast".into(), "deep".into()],
                default_effort: "fast".into(),
                more: false,
                badge: "🔥 新".into(),
                badge_warning: true,
                notice: "注意".into(),
                effort_options: vec![
                    AgentEffortOption {
                        id: "fast".into(),
                        label: "⚡\u{fe0f} Fast".into(),
                        badge: "⚡ 2×".into(),
                        badge_warning: false,
                    },
                    AgentEffortOption {
                        id: "deep".into(),
                        label: "İleri مرحبا".into(),
                        badge: "🔥 高".into(),
                        badge_warning: true,
                    },
                ],
                effort_description: "説明".into(),
            },
            AgentModelOption {
                id: "claude-haiku-4-5".into(),
                label: String::new(),
                efforts: Vec::new(),
                more: true,
                ..AgentModelOption::default()
            },
        ],
    }
}

#[test]
fn non_ascii_catalog_helpers_and_label_matching_cover_all_query_functions() {
    let unicode_cat = non_ascii_catalog();

    assert_eq!(main_models(&unicode_cat).len(), 1);
    assert_eq!(more_models(&unicode_cat).len(), 1);
    let main_opt = &unicode_cat.models[0];
    let more_opt = &unicode_cat.models[1];
    assert_eq!(option_name(main_opt), "İstambul ⚡\u{fe0f} Café · مرحبا");
    assert_eq!(option_name(more_opt), "claude-haiku-4-5");

    assert_eq!(plain_effort_name(""), "");
    assert_eq!(plain_effort_name("xhigh"), "Extra");
    assert_eq!(plain_effort_name("éLAN"), "Élan");
    assert_eq!(plain_effort_name("İSTANBUL"), "İstanbul");
    assert_eq!(plain_effort_name("ß"), "SS");
    assert_eq!(plain_effort_name("⚡\u{fe0f} fast"), "⚡\u{fe0f} fast");

    let choices = effort_choices(main_opt);
    assert_eq!(choices[0].label, "⚡\u{fe0f} Fast");
    assert_eq!(choices[1].label, "İleri مرحبا");
    assert_eq!(effort_name("fast", Some(main_opt)), "⚡\u{fe0f} Fast");
    assert_eq!(effort_name("élan", None), "Élan");
    assert_eq!(effort_for_model_change(main_opt, Some("DEEP")), "deep");
    assert_eq!(effort_for_model_change(main_opt, Some("⚡")), "fast");
    assert_eq!(
        row_action(main_opt, &ModelSelection::default()),
        ModelRowAction::ChooseEffort("claude-opus-5-5".into())
    );

    // Lowercasing 'İ' changes byte length (2 -> 3 bytes); match must still succeed cleanly.
    let matched = match_current_label(Some("İstambul ⚡\u{fe0f} Café · مرحبا · İleri مرحبا"), &unicode_cat);
    assert_eq!(
        matched,
        ModelSelection {
            model_id: Some("claude-opus-5-5".into()),
            effort: Some("deep".into()),
        }
    );
    let paren = match_current_label(Some("İ (claude-opus-5-5) · ⚡\u{fe0f} fast"), &unicode_cat);
    assert_eq!(paren.model_id.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(paren.effort.as_deref(), Some("fast"));

    let in_use = AgentModelInUse {
        model: "claude-opus-5-5".into(),
        effort: "deep".into(),
    };
    assert_eq!(
        current_label(
            Some("İstambul ⚡\u{fe0f} Café · مرحبا"),
            Some(&in_use),
            Some(&unicode_cat)
        )
        .as_deref(),
        Some("İstambul ⚡\u{fe0f} Café · مرحبا · deep")
    );

    let now = Instant::now();
    let failed = ModelChangeState::Failed {
        detail: "Échec ⚡".into(),
        failed_at: now,
    };
    assert!(!failed.is_pending());
    assert!(failed.is_failed_at(now));
    assert_eq!(failed.failure_detail_at(now), Some("Échec ⚡"));
    assert_eq!(
        effective_selection(
            Some("İstambul ⚡\u{fe0f} Café · مرحبا · ⚡\u{fe0f} Fast"),
            Some(&failed),
            &unicode_cat,
            now,
        ),
        ModelSelection {
            model_id: Some("claude-opus-5-5".into()),
            effort: Some("fast".into()),
        }
    );
    let chip = chip_state(
        Some("İstambul ⚡\u{fe0f} Café · مرحبا · İleri مرحبا"),
        Some(&failed),
        Some(&unicode_cat),
        now,
    )
    .expect("chip");
    assert_eq!(chip.model, "İstambul ⚡\u{fe0f} Café · مرحبا");
    assert_eq!(chip.effort.as_deref(), Some("İleri مرحبا"));
    assert!(chip.is_failed);
}

#[test]
fn non_ascii_decision_and_absurd_length_bounds_cover_remaining_public_functions() {
    let unicode_cat = non_ascii_catalog();

    assert_eq!(
        model_switch_state_refusal(PanelAgentState::WaitingForInput, false),
        None
    );
    assert!(model_switch_step_state_allowed(PanelAgentState::WaitingForInput, false).is_ok());

    let switch_decision = decide_model_switch(&ModelSwitchInput {
        kind: AgentKind::Claude,
        state: PanelAgentState::WaitingForInput,
        card_open: false,
        draft_present: true,
        request: ModelPickerRequest {
            catalog: Some(&unicode_cat),
            model_id: "claude-opus-5-5",
            effort: "fast",
            current_model_id: None,
            current_effort: None,
            switch_in_flight: false,
            input_field: &AgentInputField::Empty,
            clearing_stopped_prompt: false,
        },
    });
    let ModelSwitchDecision::Switch { plan, preserve_draft } = switch_decision else {
        panic!("expected Switch with non-ASCII catalog label, got {switch_decision:?}");
    };
    assert!(preserve_draft);
    assert!(plan.steps.iter().any(|step| matches!(
        step,
        SwitchStep::Confirm(conf) if conf.value == "İstambul ⚡\u{fe0f} Café · مرحبا"
    )));

    let non_ascii_input = AgentInputField::NonEmpty {
        text: "⚡ café İ مرحبا".into(),
        line_count: 1,
    };
    let refused = decide_model_switch(&ModelSwitchInput {
        kind: AgentKind::Claude,
        state: PanelAgentState::WaitingForInput,
        card_open: false,
        draft_present: false,
        request: ModelPickerRequest {
            catalog: Some(&unicode_cat),
            model_id: "claude-opus-5-5",
            effort: "fast",
            current_model_id: None,
            current_effort: None,
            switch_in_flight: false,
            input_field: &non_ascii_input,
            clearing_stopped_prompt: false,
        },
    });
    assert_eq!(
        refused,
        ModelSwitchDecision::Refuse {
            reason: ModelSwitchRefusal::TerminalInputNotEmpty,
            preserve_draft: false,
        }
    );
    assert!(!ModelSwitchRefusal::TerminalInputNotEmpty.message().is_empty());
    assert!(ModelSwitchRefusal::TerminalInputNotEmpty.is_state_bound());
    assert!(ModelSwitchRefusal::TerminalInputNotEmpty.to_composer_error().is_some());

    // Pathological quadratic-trap and huge-input bounds complete linearly and cap allocations.
    let trap_haystack = format!("x{}", "!a".repeat(20_000));
    let trap_needle = "!a".repeat(10_000);
    assert!(!contains_whole_word(&trap_haystack, &trap_needle));
    assert_eq!(find_whole_token_end(&trap_haystack, &trap_needle), None);

    let huge_unicode = "İ⚡".repeat(50_000);
    assert_eq!(
        plain_effort_name(&huge_unicode).chars().count(),
        // Leading 'İ' uppercases to 1 char; remaining 63 'İ' lowercase to 2 chars each + 64 '⚡'.
        1 + 63 * 2 + 64
    );
    let huge_opt = AgentModelOption {
        id: "claude-opus-5-5".into(),
        label: huge_unicode.clone(),
        ..AgentModelOption::default()
    };
    assert_eq!(option_name(&huge_opt).chars().count(), MAX_CATALOG_LABEL_CHARS);
    assert_eq!(
        current_label(Some(&huge_unicode), None, None)
            .expect("bounded")
            .chars()
            .count(),
        MAX_MODEL_LABEL_MATCH_CHARS
    );
    let _ = match_current_label(Some(&huge_unicode), &unicode_cat);
}

proptest! {
    #[test]
    fn whole_word_and_token_match_reference_on_arbitrary_unicode(
        haystack in prop_oneof![any::<String>(), tricky_unicode_strategy(40)],
        needle in prop_oneof![any::<String>(), tricky_unicode_strategy(12)],
    ) {
        let expected_word = ref_find_whole_end(&haystack, &needle, char::is_alphanumeric).is_some();
        prop_assert_eq!(contains_whole_word(&haystack, &needle), expected_word);

        let is_token = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
        let expected_token = ref_find_whole_end(&haystack, &needle, is_token);
        let actual_token = find_whole_token_end(&haystack, &needle);
        prop_assert_eq!(actual_token, expected_token);
        if let Some(end) = actual_token {
            prop_assert!(haystack.is_char_boundary(end));
            prop_assert!(haystack[..end].ends_with(&needle));
        }
    }

    #[test]
    fn public_label_functions_never_panic_on_arbitrary_unicode(
        screen_unit in prop_oneof![any::<String>(), tricky_unicode_strategy(64)],
        screen_repeat in 1usize..20,
        model_label in prop_oneof![any::<String>(), tricky_unicode_strategy(32)],
        effort_label in prop_oneof![any::<String>(), tricky_unicode_strategy(20)],
    ) {
        let screen = screen_unit.repeat(screen_repeat);
        let cat = AgentModelCatalog {
            node_id: String::new(),
            kind: SyncPanelKind::Claude as i32,
            fetched_at_ms: 1,
            models: vec![AgentModelOption {
                id: "m-1".into(),
                label: model_label,
                efforts: vec!["fast".into()],
                default_effort: "fast".into(),
                effort_options: vec![AgentEffortOption {
                    id: "fast".into(),
                    label: effort_label.clone(),
                    badge: effort_label.clone(),
                    badge_warning: false,
                }],
                ..AgentModelOption::default()
            }],
        };
        let _ = match_current_label(Some(&screen), &cat);
        if let Some(lbl) = current_label(Some(&screen), None, Some(&cat)) {
            prop_assert!(lbl.chars().count() <= MAX_MODEL_LABEL_MATCH_CHARS);
        }
        let _ = effective_selection(Some(&screen), None, &cat, Instant::now());
        if let Some(chip) = chip_state(Some(&screen), None, Some(&cat), Instant::now()) {
            prop_assert!(chip.model.chars().count() <= MAX_CATALOG_LABEL_CHARS);
        }
        prop_assert!(option_name(&cat.models[0]).chars().count() <= MAX_CATALOG_LABEL_CHARS);
        let _ = effort_choices(&cat.models[0]);
        let _ = effort_name(&effort_label, Some(&cat.models[0]));
        let _ = plain_effort_name(&effort_label);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn whole_word_and_token_match_reference_on_very_long_unicode_strings(
        prefix in tricky_unicode_strategy(30),
        needle_unit in tricky_unicode_strategy(12),
        prefix_repeat in 1usize..40,
        needle_repeat in 0usize..45,
        include_needle in any::<bool>(),
        suffix in tricky_unicode_strategy(30),
    ) {
        let needle = needle_unit.repeat(needle_repeat);
        let middle = if include_needle { needle.as_str() } else { "" };
        let haystack = format!("{}{}{}", prefix.repeat(prefix_repeat), middle, suffix);
        let expected_word = ref_find_whole_end(&haystack, &needle, char::is_alphanumeric).is_some();
        prop_assert_eq!(contains_whole_word(&haystack, &needle), expected_word);

        let is_token = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
        let expected_token = ref_find_whole_end(&haystack, &needle, is_token);
        let actual_token = find_whole_token_end(&haystack, &needle);
        prop_assert_eq!(actual_token, expected_token);
        if let Some(end) = actual_token {
            prop_assert!(haystack.is_char_boundary(end));
            prop_assert!(haystack[..end].ends_with(&needle));
        }
    }
}
