use horizon_conversation::{ComposerAction, PermissionPromptForm, PermissionPromptOption, TerminalWritePlan};

use super::super::{ComposerWriteOutcome, plan_composer_action_with_context};
use super::*;
use crate::{AgentProcessLife, Terminal};

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../horizon-conversation/tests/fixtures/",
            $name,
            ".txt"
        ))
    };
}

fn key(kind: AgentKind, screen: &str, decision: PermissionDecision) -> Result<Vec<u8>, &'static str> {
    key_in_panel(200, kind, screen, decision)
}

fn key_in_panel(
    rows: u16,
    kind: AgentKind,
    screen: &str,
    decision: PermissionDecision,
) -> Result<Vec<u8>, &'static str> {
    let (terminal, _mirror) = Terminal::spawn_synced_mirror(rows, 200, 200);
    let screen = screen.replace("\\x1b", "\x1b").trim_end().replace('\n', "\r\n");
    terminal.feed_static_bytes(screen.as_bytes());
    // A mirror has no program, so its life is "ended". The agent of these screens runs.
    LiveAgentScreen::of_program(kind, &terminal.sync_handle(), AgentProcessLife::Alive).permission_key(None, decision)
}

fn prompt(kind: PermissionPromptKind, labels: &[&str]) -> PermissionPrompt {
    PermissionPrompt {
        kind,
        title: String::new(),
        target: None,
        environment: None,
        description: None,
        fields: Vec::new(),
        code: None,
        options: labels
            .iter()
            .zip(b'1'..)
            .map(|(label, digit)| PermissionPromptOption {
                key: char::from(digit).to_string(),
                label: (*label).to_owned(),
                send_bytes: vec![digit],
                is_default: digit == b'1',
            })
            .collect(),
        default_option: Some(0),
    }
}

#[test]
fn permission_allow_takes_the_option_for_one_request() {
    for (name, kind, screen, expected) in [
        (
            "claude command",
            AgentKind::Claude,
            screen!("claude-2-1-355-command-60-columns"),
            Ok(b"1".to_vec()),
        ),
        (
            "claude command with a note about its danger",
            AgentKind::Claude,
            screen!("claude-2-1-358-command-with-warning"),
            Ok(b"1".to_vec()),
        ),
        (
            "claude edit",
            AgentKind::Claude,
            screen!("terminal/c28-claude-perm-edit-open"),
            Ok(b"1".to_vec()),
        ),
        (
            "claude fetch",
            AgentKind::Claude,
            screen!("terminal/claude-perm-webfetch"),
            Ok(b"1".to_vec()),
        ),
        // Row 1 of a plan starts auto mode. Row 2 keeps the approval of each edit.
        (
            "claude plan",
            AgentKind::Claude,
            screen!("terminal/claude-perm-plan-approval"),
            Ok(b"2".to_vec()),
        ),
        (
            "claude plan longer than the panel",
            AgentKind::Claude,
            screen!("claude-2-1-357-plan-long"),
            Ok(b"2".to_vec()),
        ),
        (
            "claude plan with its own menu",
            AgentKind::Claude,
            screen!("claude-2-1-357-plan-own-menu"),
            Ok(b"2".to_vec()),
        ),
        (
            "claude command with the text of a plan",
            AgentKind::Claude,
            screen!("claude-2-1-357-command-long"),
            Ok(b"1".to_vec()),
        ),
        (
            "claude file longer than the panel",
            AgentKind::Claude,
            screen!("claude-2-1-357-create-long"),
            Ok(b"1".to_vec()),
        ),
        // No single key selects "Yes" when the options have no numbers.
        (
            "claude command without numbers",
            AgentKind::Claude,
            screen!("claude-2-1-357-command-unnumbered"),
            Err(PERMISSION_NEEDS_TERMINAL),
        ),
        (
            "claude auto mode notice",
            AgentKind::Claude,
            screen!("claude-2-1-357-auto-check-notice"),
            Err(PERMISSION_NEEDS_TERMINAL),
        ),
        (
            "codex command",
            AgentKind::Codex,
            screen!("terminal/codex-perm-command-open"),
            Ok(b"1".to_vec()),
        ),
        (
            "agy command",
            AgentKind::Agy,
            screen!("agy-1-6-2-command"),
            Ok(b"1".to_vec()),
        ),
        ("agy edit", AgentKind::Agy, screen!("agy-1-6-2-edit"), Ok(b"1".to_vec())),
        (
            "agy file",
            AgentKind::Agy,
            screen!("agy-1-6-2-file-access-60-columns"),
            Ok(b"1".to_vec()),
        ),
        (
            "agy text field",
            AgentKind::Agy,
            screen!("agy-1-6-2-command-amend"),
            Err(PERMISSION_NEEDS_TERMINAL),
        ),
    ] {
        assert_eq!(key(kind, screen, PermissionDecision::Allow), expected, "{name}");
        assert_eq!(
            key(kind, screen, PermissionDecision::Deny),
            Ok(b"\x1b".to_vec()),
            "{name}"
        );
    }
}

#[test]
fn permission_allow_needs_the_name_of_a_tool_of_a_server() {
    let read_file = screen!("claude-2-1-358-read-file-prompt-60-columns");
    assert_eq!(
        key(AgentKind::Claude, read_file, PermissionDecision::Allow),
        Ok(b"1".to_vec())
    );
    // The notice does not show the name and the arguments of these.
    for screen in [
        screen!("claude-2-1-358-mcp-prompt-described"),
        screen!("claude-2-1-358-mcp-prompt-plain"),
        screen!("claude-2-1-358-web-search-prompt-60-columns"),
    ] {
        assert_eq!(
            key(AgentKind::Claude, screen, PermissionDecision::Allow),
            Err(PERMISSION_NOT_SHOWN)
        );
        assert_eq!(
            key(AgentKind::Claude, screen, PermissionDecision::Deny),
            Ok(b"\x1b".to_vec())
        );
    }
}

#[test]
fn permission_allow_reads_the_rows_of_a_plan_above_the_panel() {
    let plan = screen!("claude-2-1-357-plan-long");
    assert!(plan.lines().count() > 90);
    for rows in [12, 30] {
        assert_eq!(
            key_in_panel(rows, AgentKind::Claude, plan, PermissionDecision::Allow),
            Ok(b"2".to_vec()),
            "{rows} rows"
        );
    }
}

#[test]
fn permission_allow_never_takes_an_option_with_a_wider_grant() {
    for (kind, labels) in [
        (
            PermissionPromptKind::Command,
            &["Yes, and don't ask again for ls", "No"][..],
        ),
        (
            PermissionPromptKind::Edit,
            &["Yes, allow all edits during this session", "No"],
        ),
        (PermissionPromptKind::Tool, &["Yes, always allow", "No"]),
        (
            PermissionPromptKind::Tool,
            &["Yes, switch to Sonnet 5.5", "No, go back"],
        ),
        (PermissionPromptKind::Command, &["Yes", "Yes, proceed", "No"]),
        (
            PermissionPromptKind::Plan,
            &["Yes, and use auto mode", "Tell Claude what to change"],
        ),
        (PermissionPromptKind::Plan, &["Yes", "No, keep planning"]),
        (PermissionPromptKind::Unknown, &["Yes", "No"]),
        (PermissionPromptKind::TrustFolder, &["Yes, proceed", "No, exit"]),
        (PermissionPromptKind::Command, &["No"]),
    ] {
        let prompt = prompt(kind, labels);
        assert_eq!(
            permission_key(&prompt, PermissionDecision::Allow),
            Err(PERMISSION_NEEDS_TERMINAL),
            "{labels:?}"
        );
        assert_eq!(permission_key(&prompt, PermissionDecision::Deny), Ok(b"\x1b".to_vec()));
    }
}

#[test]
fn permission_allow_accepts_only_a_digit_as_its_key() {
    let mut prompt = prompt(PermissionPromptKind::Command, &["Yes", "No"]);
    prompt.options[0].send_bytes = b"\r".to_vec();
    assert_eq!(
        permission_key(&prompt, PermissionDecision::Allow),
        Err(PERMISSION_NEEDS_TERMINAL)
    );
}

/// What **Stop** writes for the prompt of `kind` above `field`.
fn stop(agent: AgentKind, prompt: &PermissionPrompt, field: &AgentInputField) -> ComposerWriteOutcome {
    let state = PanelAgentState::PermissionOpen(PermissionPromptForm::from_prompt(prompt));
    plan_composer_action_with_context(
        &ComposerAction::Interrupt,
        agent,
        state,
        Some(prompt),
        true,
        field,
        false,
    )
}

#[test]
fn stop_keeps_its_key_when_a_draft_has_the_keyboard() {
    let writes = |bytes: &[u8]| {
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: bytes.to_vec(),
            follow_up: None,
        })
    };
    let draft = AgentInputField::NonEmpty {
        text: "half a sentence".into(),
        line_count: 1,
    };
    let (open, above_draft) = (
        prompt(PermissionPromptKind::Command, &["Yes", "No"]),
        prompt(PermissionPromptKind::Command, &[]),
    );
    let unknown = prompt(PermissionPromptKind::Unknown, &[]);
    assert_eq!(stop(AgentKind::Claude, &above_draft, &draft), writes(b"\x03"));
    for (agent, prompt, field) in [
        (AgentKind::Claude, &open, &AgentInputField::Unavailable),
        (AgentKind::Claude, &above_draft, &AgentInputField::Unavailable),
        (AgentKind::Claude, &unknown, &draft),
        (AgentKind::Codex, &above_draft, &draft),
    ] {
        assert_eq!(stop(agent, prompt, field), writes(b"\x1b"), "{agent:?} {field:?}");
    }
}

#[test]
fn a_prompt_of_an_agent_that_ended_is_closed() {
    let live = |state| LiveAgentScreen {
        document: None,
        state,
        field: AgentInputField::Unavailable,
        field_is_free: false,
        dialog_waits_below_view: false,
        shows_transcript_view: false,
        command_menu: CommandMenu::default(),
        draft_has_keys: false,
    };
    for decision in [PermissionDecision::Allow, PermissionDecision::Deny] {
        assert_eq!(
            live(PanelAgentState::Exited).permission_key(None, decision),
            Err(PERMISSION_PROMPT_CLOSED)
        );
        assert_eq!(
            live(PanelAgentState::AlternateScreen).permission_key(None, decision),
            Err(PERMISSION_PROMPT_OUT_OF_VIEW)
        );
    }
}
