use super::{AutoModeStart, auto_mode_args, program_words_for_test};
use crate::config::Config;
use crate::panel::{PanelKind, PanelOptions, PanelResume, default_shell, launch_command_for_test};
use crate::runtime_state::{AgentSessionBinding, PanelState};

mod codex_daemon;
mod programs;

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(ToString::to_string).collect()
}

fn start(kind: PanelKind, command: Option<&str>, words: &[&str]) -> AutoModeStart {
    AutoModeStart::of(kind, command, &args(words))
}

fn launch_line(options: &PanelOptions) -> String {
    let (_, launch_args) = launch_command_for_test(options);
    assert_eq!(launch_args.len(), 2, "{launch_args:?}");
    assert_eq!(launch_args[0], "-ic");
    launch_args[1].clone()
}

fn browser_config() -> crate::browser::BrowserConfig {
    crate::browser::BrowserConfig::default()
}

#[test]
fn only_a_reviewed_mode_is_a_default_and_never_a_bypass_mode() {
    assert_eq!(auto_mode_args(PanelKind::Codex), ["--approve-for-me"]);
    assert_eq!(auto_mode_args(PanelKind::Claude), ["--permission-mode", "auto"]);
    assert_eq!(auto_mode_args(PanelKind::Agy), ["--mode", "auto"]);
    assert_eq!(auto_mode_args(PanelKind::Grok), ["--permission-mode", "auto"]);
    for kind in [
        PanelKind::OpenCode,
        PanelKind::KiloCode,
        PanelKind::Pi,
        PanelKind::Shell,
        PanelKind::Command,
        PanelKind::Ssh,
    ] {
        assert!(auto_mode_args(kind).is_empty(), "{kind:?}");
    }
    for kind in crate::all_agent_kinds() {
        for word in auto_mode_args(*kind) {
            let word = word.to_ascii_lowercase();
            assert!(
                !["danger", "yolo", "bypass", "skip", "always"]
                    .iter()
                    .any(|bypass| word.contains(bypass)),
                "{kind:?} must not start in {word}"
            );
        }
    }
}

#[test]
fn a_launch_without_a_mode_gets_the_mode_of_its_program() {
    let codex = start(PanelKind::Codex, None, &["--no-alt-screen"]);
    assert_eq!(codex.args, ["--no-alt-screen"]);
    assert!(codex.checked.is_some(), "Codex reads --help before it adds the mode");

    let bare_codex = start(PanelKind::Codex, None, &[]);
    assert!(bare_codex.args.is_empty());
    assert!(bare_codex.checked.is_some());

    let named_codex = start(PanelKind::Codex, None, &["--approve-for-me", "--no-alt-screen"]);
    assert_eq!(
        named_codex, codex,
        "the argument of the preset becomes the checked form, so an earlier Codex still starts"
    );

    let default_word = start(PanelKind::Codex, Some(" codex "), &[]);
    assert!(default_word.checked.is_some(), "the default program named as a command");

    let grok = start(PanelKind::Grok, None, &["-m", "grok-build"]);
    assert_eq!(grok.args, ["-m", "grok-build"]);
    assert!(grok.checked.is_some());
    assert_eq!(
        start(PanelKind::Grok, None, &["--permission-mode", "auto"]).args,
        [""; 0]
    );

    for kind in [PanelKind::Claude, PanelKind::Agy] {
        let mode = auto_mode_args(kind);
        let bare = start(kind, None, &[]);
        assert_eq!(bare.args, mode, "{kind:?}");
        assert!(bare.checked.is_none(), "{kind:?} passes its mode as before");

        let with_model = start(kind, None, &["--model", "fast"]);
        assert_eq!(with_model.args, [mode.clone(), args(&["--model", "fast"])].concat());

        let named: Vec<&str> = mode.iter().map(String::as_str).collect();
        assert_eq!(start(kind, None, &named).args, mode, "{kind:?} gets the mode one time");
    }
}

#[test]
fn a_launch_that_selects_a_mode_itself_stays_unchanged() {
    let cases: &[(PanelKind, &[&str])] = &[
        (PanelKind::Codex, &["--sandbox", "read-only"]),
        (PanelKind::Codex, &["--sandbox=read-only"]),
        (PanelKind::Codex, &["-s", "danger-full-access"]),
        (PanelKind::Codex, &["-sread-only"]),
        (PanelKind::Codex, &["--ask-for-approval", "never"]),
        (PanelKind::Codex, &["-a", "on-request"]),
        (PanelKind::Codex, &["--dangerously-bypass-approvals-and-sandbox"]),
        (PanelKind::Codex, &["--yolo"]),
        (PanelKind::Codex, &["--full-auto"]),
        (PanelKind::Codex, &["--not-so-yolo"]),
        (PanelKind::Codex, &["-c", "approval_policy=\"never\""]),
        (PanelKind::Codex, &["--config", "sandbox_mode=\"read-only\""]),
        (PanelKind::Codex, &["--config=approvals_reviewer=\"user\""]),
        (PanelKind::Codex, &["--approve-for-me", "--sandbox", "read-only"]),
        (PanelKind::Codex, &["-c", "default_permissions=\"work\""]),
        (PanelKind::Codex, &["--profile", "work"]),
        (PanelKind::Codex, &["--profile=work"]),
        (PanelKind::Codex, &["-p", "work"]),
        (PanelKind::Codex, &["-pwork"]),
        (PanelKind::Codex, &["--no-alt-screen", "--profile", "work"]),
        (PanelKind::Claude, &["--permission-mode", "plan"]),
        (PanelKind::Claude, &["--permission-mode=manual"]),
        (PanelKind::Claude, &["--dangerously-skip-permissions"]),
        (PanelKind::Agy, &["--mode", "plan"]),
        (PanelKind::Agy, &["--mode=accept-edits"]),
        (PanelKind::Agy, &["--dangerously-skip-permissions"]),
        (PanelKind::Grok, &["--permission-mode", "plan"]),
        (PanelKind::Grok, &["--always-approve"]),
        (PanelKind::Grok, &["--yolo"]),
    ];
    for (kind, words) in cases {
        let launch = start(*kind, None, words);
        assert_eq!(launch.args, args(words), "{kind:?} {words:?}");
        assert!(launch.checked.is_none(), "{kind:?} {words:?}");
    }
}

#[test]
fn a_codex_launch_that_resumes_or_forks_a_conversation_gets_no_mode() {
    // Codex can exit when it cannot apply the mode to a saved conversation.
    // Without the mode it restores the settings that the conversation had.
    for words in [
        &["--no-alt-screen", "resume", "thread-7"][..],
        &["resume", "--last"][..],
        &["fork", "thread-7"][..],
        &["--approve-for-me", "resume", "thread-7"][..],
    ] {
        let launch = start(PanelKind::Codex, None, words);
        assert_eq!(launch.args, args(words), "{words:?}");
        assert!(launch.checked.is_none(), "{words:?}");
    }
    let fresh = start(PanelKind::Codex, None, &["--no-alt-screen"])
        .checked
        .expect("a new conversation gets the mode");
    assert!(fresh.for_launch(&args(&["--no-alt-screen"])).is_some());
    assert!(
        fresh
            .for_launch(&args(&["--no-alt-screen", "resume", "thread-7"]))
            .is_none(),
        "the caller adds the subcommand after the rule"
    );
    // The resume option of Grok is not a subcommand that refuses the mode.
    let grok = start(PanelKind::Grok, None, &["--resume", "session-42"]);
    assert!(grok.checked.is_some());
}

#[test]
fn a_custom_program_and_a_program_without_a_mode_stay_unchanged() {
    for (kind, command) in [
        (PanelKind::Codex, Some("/opt/custom-codex")),
        (PanelKind::Claude, Some("claude-wrapper")),
        (PanelKind::Grok, Some("custom-grok")),
        (PanelKind::OpenCode, None),
        (PanelKind::KiloCode, None),
        (PanelKind::Pi, None),
        (PanelKind::Shell, None),
        (PanelKind::Command, Some("codex")),
    ] {
        for words in [&[][..], &["--model", "fast"][..]] {
            let launch = start(kind, command, words);
            assert_eq!(launch.args, args(words), "{kind:?} {command:?}");
            assert!(launch.checked.is_none(), "{kind:?} {command:?}");
        }
    }
}

#[test]
fn the_checked_words_are_for_the_shells_that_read_them() {
    let codex = start(PanelKind::Codex, None, &[]).checked.expect("checked Codex mode");
    let words = "$(codex --help 2>/dev/null </dev/null | grep -F -e \"--approve-for-me\" >/dev/null \
                 && { grep -q -s -E -e \"^[[:space:]]*approvals_reviewer[[:space:]]*=\" \
                 \"${CODEX_HOME:-$HOME/.codex}/config.toml\" .codex/config.toml \
                 || printf %s \"--approve-for-me\"; })";
    let grok = start(PanelKind::Grok, None, &[]).checked.expect("checked Grok mode");
    assert_eq!(
        grok.shell_words("/bin/bash").as_deref(),
        Some(
            "$(grok --help 2>/dev/null </dev/null | grep -F -e \"acceptEdits, auto,\" >/dev/null \
             && printf %s \"--permission-mode auto\")"
        )
    );
    for shell in ["/bin/bash", "/bin/zsh", "/bin/sh", "/usr/bin/dash", "ksh"] {
        assert_eq!(codex.shell_words(shell).as_deref(), Some(words), "{shell}");
    }
    for shell in ["/usr/bin/fish", "/bin/tcsh", "nu", "xonsh", ""] {
        assert_eq!(
            codex.shell_words(shell),
            None,
            "{shell} gets the arguments that a launch had before"
        );
    }
}

#[test]
fn the_script_for_a_machine_holds_no_character_that_a_login_shell_changes() {
    for kind in [PanelKind::Codex, PanelKind::Grok] {
        let checked = start(kind, None, &[]).checked.expect("checked mode");
        let command = checked.remote_command(&["'--no-alt-screen'".to_string()]);
        let script = command
            .strip_prefix("sh -c '")
            .and_then(|rest| rest.strip_suffix("' sh '--no-alt-screen'"))
            .unwrap_or_else(|| panic!("sh reads the script and gets the arguments: {command}"));
        assert!(!script.contains(['\'', '\\', '!']), "{script}");
        assert!(
            !script.split_whitespace().any(|word| matches!(word, ";" | "\\;")),
            "no word of the script ends the tmux command: {script}"
        );
    }
}

#[test]
fn each_default_preset_starts_its_agent_in_the_mode() {
    let presets = Config::default().presets;
    let line_of = |kind: PanelKind| {
        let preset = presets
            .iter()
            .find(|preset| preset.kind == kind)
            .unwrap_or_else(|| panic!("default preset of {kind:?}"));
        launch_line(&preset.to_panel_options(&browser_config()))
    };

    let codex = line_of(PanelKind::Codex);
    assert!(
        codex.starts_with(&format!("{} ", program_words_for_test(PanelKind::Codex))),
        "{codex}"
    );
    assert!(codex.ends_with(" --no-alt-screen"), "{codex}");
    assert!(
        !codex.contains(" --approve-for-me --no-alt-screen"),
        "the launch passes the mode of Codex only in the checked form: {codex}"
    );
    assert_eq!(
        line_of(PanelKind::Grok),
        format!("{} --no-leader", program_words_for_test(PanelKind::Grok))
    );
    // A Grok panel offers to continue its work only with empty launch
    // arguments, so its preset names no mode and the launch adds it.
    assert!(
        presets
            .iter()
            .filter(|preset| preset.kind == PanelKind::Grok)
            .all(|preset| preset.args.is_empty())
    );
    assert!(line_of(PanelKind::Claude).ends_with(" --permission-mode auto"));
    assert_eq!(line_of(PanelKind::Agy), "agy --mode auto");
    assert_eq!(line_of(PanelKind::OpenCode), "opencode");
    assert_eq!(line_of(PanelKind::KiloCode), "kilo");
    assert_eq!(line_of(PanelKind::Pi), "pi");
}

#[test]
fn the_shell_of_this_test_reads_the_checked_words() {
    let shell = default_shell();
    let name = std::path::Path::new(&shell)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string();
    if matches!(name.as_str(), "bash" | "zsh" | "sh" | "dash" | "ksh") {
        for kind in [PanelKind::Codex, PanelKind::Grok] {
            assert!(
                program_words_for_test(kind).contains("--help"),
                "{kind:?} starts in its mode through {shell}"
            );
        }
    }
}

#[test]
fn a_panel_without_a_preset_starts_in_the_mode() {
    // A paired device that names no preset of this home, and each caller that
    // gives only the kind of the panel.
    for kind in [PanelKind::Codex, PanelKind::Grok] {
        let line = launch_line(&PanelOptions {
            kind,
            ..PanelOptions::default()
        });
        assert!(line.starts_with(&program_words_for_test(kind)), "{kind:?}: {line}");
    }
    let claude = launch_line(&PanelOptions {
        kind: PanelKind::Claude,
        ..PanelOptions::default()
    });
    assert!(claude.ends_with(" --permission-mode auto"), "{claude}");
    let agy = launch_line(&PanelOptions {
        kind: PanelKind::Agy,
        ..PanelOptions::default()
    });
    assert_eq!(agy, "agy --mode auto");
}

#[test]
fn a_restored_panel_with_arguments_from_an_earlier_version_starts_in_the_mode() {
    // A restored Codex panel without a saved conversation starts a new one.
    let saved = PanelState {
        local_id: "codex-panel".to_string(),
        name: "Codex".to_string(),
        kind: PanelKind::Codex,
        args: args(&["--no-alt-screen"]),
        resume: PanelResume::Last,
        ..PanelState::default()
    };
    let options = saved.to_panel_options(&browser_config());
    assert!(options.is_restore);

    let line = launch_line(&options);

    assert!(
        line.starts_with(&format!("{} ", program_words_for_test(PanelKind::Codex))),
        "{line}"
    );
    assert!(line.ends_with(" --no-alt-screen"), "{line}");

    // With a saved conversation Codex restores the settings of that
    // conversation: the mode could make Codex exit.
    let resumed = PanelState {
        session_binding: Some(AgentSessionBinding::new(
            PanelKind::Codex,
            "thread-7".to_string(),
            None,
            None,
            None,
        )),
        ..saved
    };
    let line = launch_line(&resumed.to_panel_options(&browser_config()));
    assert!(line.starts_with("codex "), "{line}");
    assert!(line.ends_with(" --no-alt-screen resume thread-7"), "{line}");
    assert!(!line.contains("--approve-for-me"), "{line}");

    let claude = PanelState {
        local_id: "claude-panel".to_string(),
        name: "Claude Code".to_string(),
        kind: PanelKind::Claude,
        resume: PanelResume::Last,
        ..PanelState::default()
    };
    let line = launch_line(&claude.to_panel_options(&browser_config()));
    assert!(line.ends_with(" --permission-mode auto"), "{line}");
}

#[test]
fn a_restored_panel_keeps_the_mode_that_its_arguments_select() {
    let saved = PanelState {
        local_id: "codex-panel".to_string(),
        name: "Codex".to_string(),
        kind: PanelKind::Codex,
        args: args(&["--sandbox", "read-only", "--no-alt-screen"]),
        ..PanelState::default()
    };

    let line = launch_line(&saved.to_panel_options(&browser_config()));

    assert!(line.starts_with("codex "), "{line}");
    assert!(!line.contains("--approve-for-me"), "{line}");
    assert!(line.ends_with(" --sandbox read-only --no-alt-screen"), "{line}");
}
