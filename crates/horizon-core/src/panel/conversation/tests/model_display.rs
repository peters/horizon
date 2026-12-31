//! How the live status and confirmations reach the desktop chip and the home catalog.

use std::time::Instant;

use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, extract_model_info};
use horizon_sync_protocol::{AgentModelCatalog, AgentModelOption, PanelKind};

use crate::agent_work::AgentModelInUse;
use crate::{chip_state, current_label, match_current_label};

fn catalog() -> AgentModelCatalog {
    AgentModelCatalog {
        kind: PanelKind::Codex as i32,
        models: vec![AgentModelOption {
            id: "route-v2".into(),
            label: "Harbour".into(),
            efforts: vec!["max".into(), "persistent".into()],
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn screen_label(line: &str) -> Option<String> {
    let screen = TerminalLines {
        base_line: 0,
        lines: vec![
            TerminalLine::from_raw("› Status"),
            TerminalLine::from_raw(""),
            TerminalLine::from_raw(line),
        ],
    };
    extract_model_info(AgentKind::Codex, &screen).map(|info| info.display_label())
}

fn check_reported_level(line: &str) {
    let catalog = catalog();
    let screen = screen_label(line).expect("live model");
    let selected = match_current_label(Some(&screen), &catalog);
    assert_eq!(selected.model_id.as_deref(), Some("route-v2"), "{line}");
    assert_eq!(selected.effort.as_deref(), Some("persistent"), "{line}");

    let previous = AgentModelInUse {
        model: "route-v2".into(),
        effort: "max".into(),
    };
    let label = current_label(Some(&screen), Some(&previous), Some(&catalog));
    let chip = chip_state(label.as_deref(), None, Some(&catalog), Instant::now()).expect("listed model");
    assert_eq!(chip.model, "Harbour");
    assert_eq!(chip.effort.as_deref(), Some("Persistent"));
}

#[test]
fn live_footer_keeps_the_level_without_a_speed_suffix() {
    for line in [
        "  Harbour persistent · context 38% left · ~/demo",
        "  Harbour persistent · Context 38% left · ~/demo",
        "  Harbour persistent fast · context 38% left · ~/demo",
        "  Harbour persistent ultrafast · Context 38% left · ~/demo",
    ] {
        check_reported_level(line);
    }
}

#[test]
fn confirmation_supersedes_the_previous_level_before_another_turn() {
    check_reported_level("• Model changed to route-v2 persistent for this session only");
    check_reported_level("• Model changed to route-v2 persistent");
    check_reported_level("• Model changed to route-v2 persistent for this session only.");
}

#[test]
fn a_longer_registered_name_wins_over_a_shorter_name_and_level() {
    let mut catalog = catalog();
    catalog.models.push(AgentModelOption {
        id: "route-plus".into(),
        label: "Harbour Persistent".into(),
        efforts: vec!["max".into()],
        ..Default::default()
    });
    for line in [
        "  Harbour Persistent · context 38% left",
        "  Harbour Persistent fast · context 38% left",
    ] {
        let label = screen_label(line);
        let selected = match_current_label(label.as_deref(), &catalog);
        assert_eq!(selected.model_id.as_deref(), Some("route-plus"), "{line}");
        assert_eq!(selected.effort, None);
    }
}

#[test]
fn similar_words_and_unlisted_levels_are_not_selected() {
    let mut catalog = catalog();
    for line in [
        "• Model changed to route-v2 persistent-mode",
        "• Model changed to route-v2 persistent connection",
        "  Harbour persistently · context 38% left",
    ] {
        let selected = match_current_label(screen_label(line).as_deref(), &catalog);
        assert_eq!(selected.effort, None, "{line}");
    }
    assert_eq!(screen_label("• Harbour persistent · ~/demo"), None);
    assert_eq!(screen_label("  Harbour persistent · ~/demo"), None);
    catalog.models[0].efforts = vec!["max".into()];
    let label = screen_label("  Harbour persistent · context 38% left");
    let selected = match_current_label(label.as_deref(), &catalog);
    assert_eq!(selected.model_id.as_deref(), Some("route-v2"));
    assert_eq!(selected.effort, None);
}

#[test]
fn pi_screen_confirmations_and_footers_resolve_against_provider_qualified_catalog() {
    let catalog = AgentModelCatalog {
        kind: PanelKind::Pi as i32,
        models: vec![
            AgentModelOption {
                id: "demo-pool/sample-reasoner".into(),
                label: "Sample Reasoner".into(),
                efforts: vec![
                    "off".into(),
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into(),
                ],
                default_effort: "xhigh".into(),
                ..Default::default()
            },
            AgentModelOption {
                id: "alpha/shared-fast".into(),
                label: "Shared Fast (alpha)".into(),
                efforts: vec!["off".into()],
                default_effort: "off".into(),
                ..Default::default()
            },
            AgentModelOption {
                id: "beta/shared-fast".into(),
                label: "Shared Fast (beta)".into(),
                efforts: vec!["off".into(), "low".into()],
                default_effort: "low".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    // Unambiguous bare model ID from `Model: <id>` + `Thinking level: <level>` matches `provider/<id>`.
    let screen = TerminalLines::from_raw_lines(0, [" Model: sample-reasoner", " Thinking level: xhigh"]);
    let extracted = extract_model_info(AgentKind::Pi, &screen).expect("pi confirmation");
    let combined = current_label(Some(&extracted.display_label()), None, Some(&catalog));
    let chip = chip_state(combined.as_deref(), None, Some(&catalog), Instant::now()).expect("pi chip");
    assert_eq!(chip.model, "Sample Reasoner");
    assert_eq!(chip.effort.as_deref(), Some("Extra"));

    // Ambiguous bare model ID across providers does not guess, while `provider/<id>` from multi-provider footer or transcript resolves.
    assert_eq!(match_current_label(Some("shared-fast · off"), &catalog).model_id, None);
    let multi_footer = TerminalLines::from_raw_lines(0, ["12.0%/200k (auto)    (beta) shared-fast • low"]);
    let footer_info = extract_model_info(AgentKind::Pi, &multi_footer).expect("pi multi-provider footer");
    let selected = match_current_label(Some(&footer_info.display_label()), &catalog);
    assert_eq!(selected.model_id.as_deref(), Some("beta/shared-fast"));
    assert_eq!(selected.effort.as_deref(), Some("low"));
}
