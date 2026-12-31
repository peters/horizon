//! Exhaustive unit and generated-matrix tests for [`decide_model_switch`],
//! [`model_switch_state_refusal`], [`model_switch_step_state_allowed`], and
//! the pure model chip / catalog matching helpers.

use std::time::{Duration, Instant};

use horizon_conversation::{AgentKind, PermissionPromptForm, QuestionCardForm, QuestionFocus};
use horizon_sync_protocol::{AgentEffortOption, AgentModelCatalog, AgentModelOption, PanelKind as SyncPanelKind};

use crate::agent_work::AgentModelInUse;
use crate::panel::conversation::composer::PanelAgentState;
use crate::panel::conversation::model_picker::{
    MODEL_CATALOG_UNAVAILABLE_REASON, MODEL_CHANGE_FAILURE_WINDOW, MODEL_CHANGE_SETTLE_WINDOW, MODEL_READ_ONLY_REASON,
    MODEL_UNSUPPORTED_REASON, ModelChangeState, ModelChipClickState, ModelPickerRequest, ModelRowAction,
    ModelSelection, ModelSwitchDecision, ModelSwitchInput, ModelSwitchRefusal, agent_kind_supports_model_picker,
    chip_state, current_label, decide_model_switch, effective_selection, effort_choices, main_models,
    match_current_label, model_chip_click_state, model_switch_state_refusal, model_switch_step_state_allowed,
    more_models, row_action,
};
use crate::sync::SwitchStep;

const ALL_AGENT_KINDS: [AgentKind; 7] = [
    AgentKind::Claude,
    AgentKind::Codex,
    AgentKind::OpenCode,
    AgentKind::Agy,
    AgentKind::KiloCode,
    AgentKind::Pi,
    AgentKind::Grok,
];

fn all_panel_states() -> [PanelAgentState; 14] {
    [
        PanelAgentState::WaitingForInput,
        PanelAgentState::Working,
        PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
            option_count: 3,
            has_default: true,
        }),
        PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown),
        PanelAgentState::OverlayOpen,
        PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
            option_count: 2,
            free_text_option: Some(3),
            tab_count: 1,
            active_tab: Some(0),
            has_cursor: true,
            focus: QuestionFocus::Choice,
        }),
        PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
            option_count: 2,
            free_text_option: None,
            tab_count: 1,
            active_tab: Some(0),
            has_cursor: true,
            focus: QuestionFocus::Choice,
        }),
        PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
            option_count: 2,
            free_text_option: Some(3),
            tab_count: 1,
            active_tab: Some(0),
            has_cursor: true,
            focus: QuestionFocus::Choice,
            is_answered: false,
        }),
        PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
            option_count: 2,
            free_text_option: None,
            tab_count: 1,
            active_tab: Some(0),
            has_cursor: true,
            focus: QuestionFocus::Choice,
            is_answered: false,
        }),
        PanelAgentState::QuestionOpen(QuestionCardForm::Review {
            option_count: 2,
            tab_count: 2,
            active_tab: Some(2),
            has_cursor: true,
        }),
        PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
        PanelAgentState::Starting,
        PanelAgentState::Exited,
        PanelAgentState::AlternateScreen,
    ]
}

fn claude_catalog() -> AgentModelCatalog {
    AgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Claude as i32,
        fetched_at_ms: 1,
        models: vec![
            AgentModelOption {
                id: "claude-opus-5-5".into(),
                label: "Opus 5.5".into(),
                description: "Deepest reasoning for complex tasks".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                default_effort: "medium".into(),
                more: false,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options: vec![
                    AgentEffortOption {
                        id: "low".into(),
                        label: "Low".into(),
                        badge: String::new(),
                        badge_warning: false,
                    },
                    AgentEffortOption {
                        id: "xhigh".into(),
                        label: "Extra".into(),
                        badge: "High usage".into(),
                        badge_warning: true,
                    },
                ],
                effort_description: "Higher effort uses more tokens.".into(),
            },
            AgentModelOption {
                id: "claude-sonnet-5-5".into(),
                label: "Sonnet 5.5".into(),
                description: "Fast everyday coding".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                default_effort: "medium".into(),
                more: false,
                badge: "Recommended".into(),
                badge_warning: false,
                notice: String::new(),
                effort_options: Vec::new(),
                effort_description: String::new(),
            },
            AgentModelOption {
                id: "claude-haiku-4-5".into(),
                label: "Haiku 4.5".into(),
                description: "Lightweight".into(),
                efforts: Vec::new(),
                default_effort: String::new(),
                more: true,
                badge: "Legacy".into(),
                badge_warning: true,
                notice: "Older generation model".into(),
                effort_options: Vec::new(),
                effort_description: String::new(),
            },
        ],
    }
}

fn codex_catalog() -> AgentModelCatalog {
    AgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Codex as i32,
        fetched_at_ms: 1,
        models: vec![
            AgentModelOption {
                id: "gpt-6.2-sol".into(),
                label: "GPT-6.2-Sol".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                default_effort: "medium".into(),
                ..AgentModelOption::default()
            },
            AgentModelOption {
                id: "gpt-6.2-astra".into(),
                label: "GPT-6.2-Astra".into(),
                efforts: vec!["low".into(), "high".into(), "xhigh".into()],
                default_effort: "high".into(),
                ..AgentModelOption::default()
            },
        ],
    }
}

fn agy_catalog() -> AgentModelCatalog {
    AgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Agy as i32,
        fetched_at_ms: 1,
        models: vec![
            AgentModelOption {
                id: "gemini-4-neon".into(),
                label: "Gemini 4 Neon".into(),
                efforts: vec!["low".into(), "high".into()],
                default_effort: "high".into(),
                ..AgentModelOption::default()
            },
            AgentModelOption {
                id: "orchestrator".into(),
                label: "Orchestrator".into(),
                efforts: Vec::new(),
                default_effort: String::new(),
                ..AgentModelOption::default()
            },
        ],
    }
}

fn pi_catalog() -> AgentModelCatalog {
    AgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Pi as i32,
        fetched_at_ms: 1,
        models: vec![AgentModelOption {
            id: "demo-pool/sample-reasoner".into(),
            label: "Sample Reasoner".into(),
            efforts: vec!["off".into(), "low".into(), "xhigh".into()],
            default_effort: "xhigh".into(),
            ..AgentModelOption::default()
        }],
    }
}

fn catalog_for(kind: AgentKind) -> Option<(AgentModelCatalog, &'static str, &'static str)> {
    match kind {
        AgentKind::Claude => Some((claude_catalog(), "claude-sonnet-5-5", "medium")),
        AgentKind::Codex => Some((codex_catalog(), "gpt-6.2-astra", "high")),
        AgentKind::Agy => Some((agy_catalog(), "gemini-4-neon", "high")),
        AgentKind::Pi => Some((pi_catalog(), "demo-pool/sample-reasoner", "xhigh")),
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Grok => None,
    }
}

fn sent_chunks(decision: &ModelSwitchDecision) -> Vec<Vec<u8>> {
    match decision {
        ModelSwitchDecision::Switch { plan, .. } => plan
            .steps
            .iter()
            .filter_map(|step| match step {
                SwitchStep::Send(bytes) => Some(bytes.clone()),
                SwitchStep::Pause(_) | SwitchStep::Confirm(_) => None,
            })
            .collect(),
        ModelSwitchDecision::Unchanged { .. } | ModelSwitchDecision::Refuse { .. } => Vec::new(),
    }
}

fn assert_idle_switch_chunks(kind: AgentKind, decision: &ModelSwitchDecision, draft_present: bool) {
    let ModelSwitchDecision::Switch { preserve_draft, .. } = decision else {
        panic!("expected Switch for {kind:?} idle, got {decision:?}");
    };
    assert_eq!(*preserve_draft, draft_present);
    let expected: Vec<Vec<u8>> = match kind {
        AgentKind::Claude => vec![
            b"\x15".to_vec(),
            b"/model claude-sonnet-5-5".to_vec(),
            b"\x1b".to_vec(),
            b"\r".to_vec(),
            b"\x15".to_vec(),
            b"/effort medium".to_vec(),
            b"\x1b".to_vec(),
            b"\r".to_vec(),
        ],
        AgentKind::Codex => vec![
            b"\x15".to_vec(),
            b"/model gpt-6.2-astra --reasoning=high".to_vec(),
            b"\r".to_vec(),
        ],
        AgentKind::Agy => vec![
            b"\x15".to_vec(),
            b"/model gemini-4-neon-high".to_vec(),
            b"\x1b".to_vec(),
            b"\r".to_vec(),
        ],
        AgentKind::Pi => vec![
            b"\x15".to_vec(),
            b"/model demo-pool/sample-reasoner".to_vec(),
            b"\x1b".to_vec(),
            b"\r".to_vec(),
            b"\x15".to_vec(),
            b"/thinking xhigh".to_vec(),
            b"\x1b".to_vec(),
            b"\r".to_vec(),
        ],
        other => unreachable!("unsupported kind {other:?}"),
    };
    assert_eq!(sent_chunks(decision), expected);
}

#[test]
fn generated_matrix_all_agent_kinds_x_all_states_x_card_open_x_draft_present() {
    let states = all_panel_states();

    for kind in ALL_AGENT_KINDS {
        let cat_entry = catalog_for(kind);
        let (catalog_ref, model_id, effort) = match &cat_entry {
            Some((cat, model, eff)) => (Some(cat), *model, *eff),
            None => (None, "any-model", ""),
        };

        for state in states {
            for card_open in [false, true] {
                for draft_present in [false, true] {
                    let decision = decide_model_switch(&ModelSwitchInput {
                        kind,
                        state,
                        card_open,
                        draft_present,
                        request: ModelPickerRequest {
                            catalog: catalog_ref,
                            model_id,
                            effort,
                            current_model_id: None,
                            current_effort: None,
                            switch_in_flight: false,
                            clearing_stopped_prompt: false,
                        },
                    });

                    match kind {
                        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Grok => {
                            assert_eq!(
                                decision,
                                ModelSwitchDecision::Refuse {
                                    reason: ModelSwitchRefusal::UnsupportedAgent,
                                    preserve_draft: draft_present,
                                },
                                "unsupported kind={kind:?} state={state:?} card_open={card_open}"
                            );
                            assert!(sent_chunks(&decision).is_empty());
                        }
                        AgentKind::Claude | AgentKind::Codex | AgentKind::Agy | AgentKind::Pi => {
                            if let Some(expected_refusal) = model_switch_state_refusal(state, card_open) {
                                assert_eq!(
                                    decision,
                                    ModelSwitchDecision::Refuse {
                                        reason: expected_refusal,
                                        preserve_draft: draft_present,
                                    },
                                    "blocked kind={kind:?} state={state:?} card_open={card_open}"
                                );
                                assert!(sent_chunks(&decision).is_empty());
                            } else {
                                assert_eq!(state, PanelAgentState::WaitingForInput);
                                assert!(!card_open);
                                assert_idle_switch_chunks(kind, &decision, draft_present);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn unchanged_selection_and_claude_effort_only_switch_emit_exact_bytes() {
    let claude = claude_catalog();
    let codex = codex_catalog();

    // 1. Choosing the already-active Claude model + same effort writes zero bytes and keeps draft.
    for (effort, current_effort) in [
        ("medium", Some("medium")),
        ("medium", Some("Medium")),
        ("", Some("medium")),
    ] {
        let decision = decide_model_switch(&ModelSwitchInput {
            kind: AgentKind::Claude,
            state: PanelAgentState::WaitingForInput,
            card_open: false,
            draft_present: true,
            request: ModelPickerRequest {
                catalog: Some(&claude),
                model_id: "claude-opus-5-5",
                effort,
                current_model_id: Some("claude-opus-5-5"),
                current_effort,
                switch_in_flight: false,
                clearing_stopped_prompt: false,
            },
        });
        assert_eq!(decision, ModelSwitchDecision::Unchanged { preserve_draft: true });
        assert!(sent_chunks(&decision).is_empty());
    }

    // 2. Changing effort only on the active Claude model emits `/effort` directly without `/model`.
    let effort_only = decide_model_switch(&ModelSwitchInput {
        kind: AgentKind::Claude,
        state: PanelAgentState::WaitingForInput,
        card_open: false,
        draft_present: true,
        request: ModelPickerRequest {
            catalog: Some(&claude),
            model_id: "claude-opus-5-5",
            effort: "high",
            current_model_id: Some("claude-opus-5-5"),
            current_effort: Some("medium"),
            switch_in_flight: false,
            clearing_stopped_prompt: false,
        },
    });
    assert_eq!(
        sent_chunks(&effort_only),
        vec![
            b"\x15".to_vec(),
            b"/effort high".to_vec(),
            b"\x1b".to_vec(),
            b"\r".to_vec(),
        ]
    );

    // 3. Changing effort only on Codex still uses `/model <id> --reasoning=<effort>`.
    let codex_effort = decide_model_switch(&ModelSwitchInput {
        kind: AgentKind::Codex,
        state: PanelAgentState::WaitingForInput,
        card_open: false,
        draft_present: true,
        request: ModelPickerRequest {
            catalog: Some(&codex),
            model_id: "gpt-6.2-sol",
            effort: "high",
            current_model_id: Some("gpt-6.2-sol"),
            current_effort: Some("medium"),
            switch_in_flight: false,
            clearing_stopped_prompt: false,
        },
    });
    assert_eq!(
        sent_chunks(&codex_effort),
        vec![
            b"\x15".to_vec(),
            b"/model gpt-6.2-sol --reasoning=high".to_vec(),
            b"\r".to_vec(),
        ]
    );

    // 4. Changing effort only on the active Pi model emits `/thinking` directly without `/model`.
    let pi = pi_catalog();
    let pi_effort = decide_model_switch(&ModelSwitchInput {
        kind: AgentKind::Pi,
        state: PanelAgentState::WaitingForInput,
        card_open: false,
        draft_present: true,
        request: ModelPickerRequest {
            catalog: Some(&pi),
            model_id: "demo-pool/sample-reasoner",
            effort: "low",
            current_model_id: Some("demo-pool/sample-reasoner"),
            current_effort: Some("xhigh"),
            switch_in_flight: false,
            clearing_stopped_prompt: false,
        },
    });
    assert_eq!(
        sent_chunks(&pi_effort),
        vec![
            b"\x15".to_vec(),
            b"/thinking low".to_vec(),
            b"\x1b".to_vec(),
            b"\r".to_vec(),
        ]
    );
}

fn assert_claude_refusal(
    label: &str,
    request: ModelPickerRequest<'_>,
    expected: ModelSwitchRefusal,
    expected_state_bound: bool,
) {
    let decision = decide_model_switch(&ModelSwitchInput {
        kind: AgentKind::Claude,
        state: PanelAgentState::WaitingForInput,
        card_open: false,
        draft_present: true,
        request,
    });
    assert_eq!(
        decision,
        ModelSwitchDecision::Refuse {
            reason: expected,
            preserve_draft: true,
        },
        "case {label}"
    );
    assert!(!expected.message().is_empty(), "case {label} message");
    assert_eq!(expected.is_state_bound(), expected_state_bound, "case {label}");
}

#[test]
fn every_refusal_reason_is_reachable_and_has_non_empty_message() {
    let claude = claude_catalog();
    let base = ModelPickerRequest {
        catalog: Some(&claude),
        model_id: "claude-sonnet-5-5",
        effort: "medium",
        current_model_id: None,
        current_effort: None,
        switch_in_flight: false,
        clearing_stopped_prompt: false,
    };

    assert_claude_refusal(
        "switch_in_flight",
        ModelPickerRequest {
            switch_in_flight: true,
            ..base.clone()
        },
        ModelSwitchRefusal::SwitchInFlight,
        false,
    );
    assert_claude_refusal(
        "no_catalog",
        ModelPickerRequest {
            catalog: None,
            ..base.clone()
        },
        ModelSwitchRefusal::UnknownModel,
        false,
    );
    assert_claude_refusal(
        "unknown_model",
        ModelPickerRequest {
            model_id: "not-in-catalog",
            effort: "",
            ..base.clone()
        },
        ModelSwitchRefusal::UnknownModel,
        false,
    );
    assert_claude_refusal(
        "unknown_effort",
        ModelPickerRequest {
            effort: "ultra",
            ..base.clone()
        },
        ModelSwitchRefusal::UnknownEffort,
        false,
    );
    assert_claude_refusal(
        "stop_clear_in_progress",
        ModelPickerRequest {
            clearing_stopped_prompt: true,
            ..base
        },
        ModelSwitchRefusal::StopClearInProgress,
        true,
    );

    for refusal in [
        ModelSwitchRefusal::AgentBusy,
        ModelSwitchRefusal::PermissionOpen,
        ModelSwitchRefusal::UnknownPromptOpen,
        ModelSwitchRefusal::OverlayOpen,
        ModelSwitchRefusal::QuestionOpen,
        ModelSwitchRefusal::CardOpen,
        ModelSwitchRefusal::AgentStarting,
        ModelSwitchRefusal::AgentExited,
        ModelSwitchRefusal::AlternateScreenActive,
        ModelSwitchRefusal::StopClearInProgress,
        ModelSwitchRefusal::TerminalInputNotEmpty,
        ModelSwitchRefusal::SwitchInFlight,
        ModelSwitchRefusal::UnsupportedAgent,
        ModelSwitchRefusal::UnknownModel,
        ModelSwitchRefusal::UnknownEffort,
    ] {
        assert!(!refusal.message().is_empty(), "{refusal:?} must have a message");
        if refusal.is_state_bound() {
            assert!(
                refusal.to_composer_error().is_some(),
                "{refusal:?} state-bound refusal must map to a ComposerError"
            );
        }
    }
}

#[test]
fn step_state_validation_allows_only_idle_for_commands_and_parsed_permission_for_switch_question() {
    for state in all_panel_states() {
        let cmd_ok = model_switch_step_state_allowed(state, false).is_ok();
        let q_ok = model_switch_step_state_allowed(state, true).is_ok();
        assert_eq!(
            cmd_ok,
            state == PanelAgentState::WaitingForInput,
            "command step in {state:?}"
        );
        assert_eq!(
            q_ok,
            matches!(
                state,
                PanelAgentState::WaitingForInput | PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed { .. })
            ),
            "confirm question step in {state:?}"
        );
    }
}

#[test]
fn splits_main_and_more_models_and_maps_effort_names() {
    let cat = claude_catalog();
    assert_eq!(main_models(&cat).len(), 2);
    assert_eq!(more_models(&cat).len(), 1);
    let choices = effort_choices(&cat.models[0]);
    assert_eq!(choices.len(), 4);
    assert_eq!(choices[1].label, "Medium");
    assert_eq!(choices[3].label, "Extra");
    assert!(choices[3].badge_warning);
    assert_eq!(choices[3].badge, "High usage");
}

#[test]
fn current_label_prefers_live_screen_over_stale_transcript_and_fills_missing_screen_or_effort() {
    let cat = claude_catalog();
    let in_use = AgentModelInUse {
        model: "claude-opus-5-5".into(),
        effort: "high".into(),
    };

    // 1. No screen label (e.g. scrolled banner): falls back to transcript model_in_use.
    let from_transcript = current_label(None, Some(&in_use), Some(&cat));
    assert_eq!(from_transcript.as_deref(), Some("Opus 5.5 · high"));
    let chip = chip_state(from_transcript.as_deref(), None, Some(&cat), Instant::now()).expect("chip");
    assert_eq!(chip.model, "Opus 5.5");
    assert_eq!(chip.effort.as_deref(), Some("High"));
    assert!(!chip.is_pending);

    // 2. Proved screen confirmation for a DIFFERENT model ALWAYS overrides stale transcript.
    let switched = current_label(Some("Sonnet 5.5"), Some(&in_use), Some(&cat));
    assert_eq!(switched.as_deref(), Some("Sonnet 5.5"));

    // 3. Proved screen model not present in catalog STILL wins over stale transcript.
    let unlisted = current_label(Some("FutureModel 9.0"), Some(&in_use), Some(&cat));
    assert_eq!(unlisted.as_deref(), Some("FutureModel 9.0"));

    // 4. Proved screen model matching transcript model ID without effort fills effort from transcript.
    let same_model_no_effort = current_label(Some("Opus 5.5"), Some(&in_use), Some(&cat));
    assert_eq!(same_model_no_effort.as_deref(), Some("Opus 5.5 · high"));

    // 5. Parenthesized catalog ID in confirmation text matches the catalog option.
    let paren = match_current_label(Some("sonnet (claude-sonnet-5-5) · high"), &cat);
    assert_eq!(paren.model_id.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(paren.effort.as_deref(), Some("high"));
}

#[test]
fn row_action_and_effective_selection_cover_unknown_known_pending_done_and_failed() {
    let cat = claude_catalog();
    let unknown = ModelSelection::default();
    assert_eq!(
        row_action(&cat.models[0], &unknown),
        ModelRowAction::ChooseEffort("claude-opus-5-5".into())
    );
    assert_eq!(
        row_action(&cat.models[2], &unknown),
        ModelRowAction::Send {
            model_id: "claude-haiku-4-5".into(),
            effort: String::new(),
            unchanged: false,
        }
    );

    let known = ModelSelection {
        model_id: Some("claude-opus-5-5".into()),
        effort: Some("high".into()),
    };
    assert_eq!(
        row_action(&cat.models[0], &known),
        ModelRowAction::Send {
            model_id: "claude-opus-5-5".into(),
            effort: "high".into(),
            unchanged: true,
        }
    );
    assert_eq!(
        row_action(&cat.models[1], &known),
        ModelRowAction::Send {
            model_id: "claude-sonnet-5-5".into(),
            effort: "high".into(),
            unchanged: false,
        }
    );

    let now = Instant::now();
    let pending = ModelChangeState::Pending {
        model_id: "claude-sonnet-5-5".into(),
        effort: "low".into(),
    };
    assert_eq!(
        effective_selection(Some("Opus 5.5 · high"), Some(&pending), &cat, now),
        ModelSelection {
            model_id: Some("claude-sonnet-5-5".into()),
            effort: Some("low".into()),
        }
    );

    let done = ModelChangeState::Done {
        model_id: "claude-sonnet-5-5".into(),
        effort: "low".into(),
        finished_at: now,
    };
    assert_eq!(
        effective_selection(Some("Opus 5.5 · high"), Some(&done), &cat, now + Duration::from_secs(2)),
        ModelSelection {
            model_id: Some("claude-sonnet-5-5".into()),
            effort: Some("low".into()),
        }
    );
    assert_eq!(
        effective_selection(
            Some("Opus 5.5 · high"),
            Some(&done),
            &cat,
            now + MODEL_CHANGE_SETTLE_WINDOW + Duration::from_secs(1),
        ),
        known
    );

    let failed = ModelChangeState::Failed {
        detail: "refused".into(),
        failed_at: now,
    };
    let chip_failed = chip_state(Some("Opus 5.5 · high"), Some(&failed), Some(&cat), now).expect("chip");
    assert_eq!(chip_failed.model, "Opus 5.5");
    assert!(chip_failed.is_failed);
    let chip_after_fail = chip_state(
        Some("Opus 5.5 · high"),
        Some(&failed),
        Some(&cat),
        now + MODEL_CHANGE_FAILURE_WINDOW + Duration::from_secs(1),
    )
    .expect("chip");
    assert!(!chip_after_fail.is_failed);
}

#[test]
fn model_chip_click_state_table_covers_every_agent_kind_state_catalog_and_read_only_cell() {
    let kinds: [Option<AgentKind>; 8] = [
        None,
        Some(AgentKind::Claude),
        Some(AgentKind::Codex),
        Some(AgentKind::Agy),
        Some(AgentKind::OpenCode),
        Some(AgentKind::KiloCode),
        Some(AgentKind::Pi),
        Some(AgentKind::Grok),
    ];

    let mut open_count = 0usize;
    let mut disabled_count = 0usize;

    for kind in kinds {
        for state in all_panel_states() {
            for card_open in [false, true] {
                for has_catalog in [false, true] {
                    for read_only_remote in [false, true] {
                        let actual = model_chip_click_state(kind, state, card_open, has_catalog, read_only_remote);
                        let expected = match kind {
                            None => ModelChipClickState::Disabled(MODEL_UNSUPPORTED_REASON),
                            Some(k) if !agent_kind_supports_model_picker(k) => {
                                ModelChipClickState::Disabled(MODEL_UNSUPPORTED_REASON)
                            }
                            Some(_) if read_only_remote => ModelChipClickState::Disabled(MODEL_READ_ONLY_REASON),
                            Some(_) => {
                                if let Some(refusal) = model_switch_state_refusal(state, card_open) {
                                    ModelChipClickState::Disabled(refusal.message())
                                } else if !has_catalog {
                                    ModelChipClickState::Disabled(MODEL_CATALOG_UNAVAILABLE_REASON)
                                } else {
                                    ModelChipClickState::CanOpen
                                }
                            }
                        };
                        assert_eq!(
                            actual, expected,
                            "mismatch for kind={kind:?} state={state:?} card_open={card_open} has_catalog={has_catalog} read_only={read_only_remote}"
                        );
                        match actual {
                            ModelChipClickState::CanOpen => open_count += 1,
                            ModelChipClickState::Disabled(reason) => {
                                assert!(!reason.is_empty());
                                disabled_count += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    assert_eq!(
        open_count, 4,
        "only Claude, Codex, Agy, and Pi when WaitingForInput + !card_open + has_catalog + !read_only may open"
    );
    assert!(disabled_count > 0);
}

fn assert_gate_blocks_pending_actions(state: PanelAgentState) {
    use horizon_conversation::{AgentInputField, ComposerAction, ComposerError, ForwardedKey};

    use super::super::composer::{ComposerWriteOutcome, plan_composer_action_with_gate};

    let submit = ComposerAction::Submit {
        text: "draft text".into(),
        attachments: Vec::new(),
    };
    assert_eq!(
        plan_composer_action_with_gate(
            &submit,
            AgentKind::Claude,
            state,
            true,
            None,
            true,
            &AgentInputField::Empty,
            false,
        ),
        ComposerWriteOutcome::Refused(ComposerError::ModelSwitchInFlight)
    );

    let second_pick = ComposerAction::SelectModel {
        model_id: "claude-sonnet-5-5".into(),
        effort: "medium".into(),
    };
    assert_eq!(
        plan_composer_action_with_gate(
            &second_pick,
            AgentKind::Claude,
            state,
            true,
            None,
            true,
            &AgentInputField::Empty,
            false,
        ),
        ComposerWriteOutcome::Refused(ComposerError::ModelSwitchInFlight)
    );

    for blocked_action in [
        ComposerAction::ForwardKey(ForwardedKey::Esc),
        ComposerAction::ForwardKey(ForwardedKey::CtrlC),
        ComposerAction::ForwardKey(ForwardedKey::ShiftTab),
        ComposerAction::ForwardKey(ForwardedKey::Tab),
        ComposerAction::ForwardKey(ForwardedKey::Enter),
        ComposerAction::ForwardKey(ForwardedKey::Space),
        ComposerAction::AnswerPermission { option: 0 },
        ComposerAction::AnswerQuestion { option: 0 },
        ComposerAction::SubmitQuestion,
        ComposerAction::SkipQuestion,
        ComposerAction::SwitchQuestionTab { tab: 0 },
    ] {
        assert_eq!(
            plan_composer_action_with_gate(
                &blocked_action,
                AgentKind::Claude,
                state,
                true,
                None,
                true,
                &AgentInputField::Empty,
                false,
            ),
            ComposerWriteOutcome::NoWrite,
            "action {blocked_action:?} must write nothing in {state:?} while pending"
        );
    }
}

#[test]
fn model_switch_composer_gate_coerces_view_only_and_refuses_writes_while_pending() {
    use horizon_conversation::{AgentInputField, ComposerAction, ComposerError, PermissionPromptForm};

    use super::super::composer::{ComposerWriteOutcome, plan_composer_action_with_gate};
    use super::super::model_picker::ModelSwitchComposerGate;

    let parsed_perm = PermissionPromptForm::Parsed {
        option_count: 3,
        has_default: true,
    };
    assert_eq!(
        ComposerError::ModelSwitchInFlight.to_string(),
        "A model change for this agent is already running."
    );
    assert_eq!(
        ModelSwitchRefusal::SwitchInFlight.to_composer_error(),
        Some(ComposerError::ModelSwitchInFlight)
    );

    for (raw, expected_view) in [
        (PanelAgentState::WaitingForInput, PanelAgentState::WaitingForInput),
        (PanelAgentState::OverlayOpen, PanelAgentState::WaitingForInput),
        (
            PanelAgentState::PermissionOpen(parsed_perm),
            PanelAgentState::WaitingForInput,
        ),
        (
            PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown),
            PanelAgentState::WaitingForInput,
        ),
        (PanelAgentState::Working, PanelAgentState::Working),
    ] {
        let pending_gate = ModelSwitchComposerGate::derive(raw, true);
        assert_eq!(pending_gate.view_state, expected_view);
        assert!(pending_gate.block_composer_writes);
        assert_eq!(pending_gate.refusal(), Some(ComposerError::ModelSwitchInFlight));

        let idle_gate = ModelSwitchComposerGate::derive(raw, false);
        assert_eq!(idle_gate.view_state, raw);
        assert!(!idle_gate.block_composer_writes);
        assert_eq!(idle_gate.refusal(), None);
    }

    for state in [
        PanelAgentState::WaitingForInput,
        PanelAgentState::OverlayOpen,
        PanelAgentState::PermissionOpen(parsed_perm),
    ] {
        assert_gate_blocks_pending_actions(state);
    }

    // Stop keeps its existing CONV-58 / SYNC-70 cancellation meaning when Working.
    match plan_composer_action_with_gate(
        &ComposerAction::Interrupt,
        AgentKind::Claude,
        PanelAgentState::Working,
        true,
        None,
        true,
        &AgentInputField::Empty,
        false,
    ) {
        ComposerWriteOutcome::Write(plan) => assert_eq!(plan.initial, b"\x1b"),
        other => panic!("expected Interrupt write while Working, got {other:?}"),
    }

    // Once pending ends, Submit in WaitingForInput produces the exact paste bytes.
    let submit = ComposerAction::Submit {
        text: "hello".into(),
        attachments: Vec::new(),
    };
    match plan_composer_action_with_gate(
        &submit,
        AgentKind::Claude,
        PanelAgentState::WaitingForInput,
        false,
        None,
        true,
        &AgentInputField::Empty,
        false,
    ) {
        ComposerWriteOutcome::Write(plan) => assert_eq!(plan.initial, b"\x1b[200~hello\x1b[201~"),
        other => panic!("expected Submit write after switch ends, got {other:?}"),
    }

    assert_second_switch_refuses_in_flight(parsed_perm);
}

fn assert_second_switch_refuses_in_flight(parsed_perm: horizon_conversation::PermissionPromptForm) {
    let (catalog, _, _) = catalog_for(AgentKind::Claude).expect("claude catalog");
    for state in [
        PanelAgentState::OverlayOpen,
        PanelAgentState::PermissionOpen(parsed_perm),
    ] {
        let decision = decide_model_switch(&ModelSwitchInput {
            kind: AgentKind::Claude,
            state,
            card_open: true,
            draft_present: true,
            request: ModelPickerRequest {
                catalog: Some(&catalog),
                model_id: "claude-sonnet-5-5",
                effort: "medium",
                current_model_id: Some("claude-opus-5-5"),
                current_effort: Some("high"),
                switch_in_flight: true,
                clearing_stopped_prompt: false,
            },
        });
        assert_eq!(
            decision,
            ModelSwitchDecision::Refuse {
                reason: ModelSwitchRefusal::SwitchInFlight,
                preserve_draft: true,
            }
        );
    }
}
