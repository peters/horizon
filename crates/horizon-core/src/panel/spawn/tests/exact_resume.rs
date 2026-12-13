use super::{AgentLaunchContext, AgentSessionBinding, PanelKind, PanelResume, resolve_launch_command};

fn command_line(command: Option<&str>, args: &[&str], launch: AgentLaunchContext<'_>) -> String {
    let (_, args) = resolve_launch_command(
        command.map(str::to_owned),
        args.iter().map(|arg| (*arg).to_owned()).collect(),
        None,
        PanelKind::Codex,
        launch,
    );
    assert_eq!(args[0], "-ic");
    args[1].clone()
}

#[test]
fn exact_resume_without_saved_options_uses_the_inline_screen_once() {
    let binding = AgentSessionBinding::new(PanelKind::Codex, "thread-7".to_owned(), None, None, None);
    let restored = AgentLaunchContext {
        resume: &PanelResume::Last,
        session_binding: Some(&binding),
        should_resume_binding: true,
        is_restore: true,
    };
    let selected = AgentLaunchContext {
        resume: &PanelResume::Session {
            session_id: "thread-7".to_owned(),
        },
        session_binding: None,
        should_resume_binding: false,
        is_restore: false,
    };
    for launch in [restored, selected] {
        for args in [&[][..], &["--no-alt-screen"], &["--approve-for-me", "--no-alt-screen"]] {
            let cmd = command_line(None, args, launch);
            assert!(cmd.ends_with(" --no-alt-screen resume thread-7"), "{cmd}");
            assert_eq!(cmd.matches("--no-alt-screen").count(), 1);
            assert!(!cmd.contains("--approve-for-me"), "{cmd}");
            assert!(!cmd.contains("--last"), "{cmd}");
        }
    }
}

#[test]
fn exact_resume_keeps_custom_launches_and_leaves_unbound_starts_alone() {
    let launch = AgentLaunchContext {
        resume: &PanelResume::Session {
            session_id: "thread-9".to_owned(),
        },
        session_binding: None,
        should_resume_binding: false,
        is_restore: false,
    };
    for args in [&["-c", "tui.alternate_screen=always"], &["--profile", "work"]] {
        let cmd = command_line(None, args, launch);
        assert!(cmd.ends_with(&format!(" {} resume thread-9", args.join(" "))), "{cmd}");
        assert!(!cmd.contains("--no-alt-screen"), "{cmd}");
    }
    assert_eq!(command_line(Some("wrapper"), &[], launch), "wrapper resume thread-9");
    for resume in [PanelResume::Fresh, PanelResume::Last] {
        let cmd = command_line(
            None,
            &[],
            AgentLaunchContext {
                resume: &resume,
                ..launch
            },
        );
        assert!(!cmd.contains("--no-alt-screen"), "{cmd}");
        assert!(!cmd.contains(" resume "), "{cmd}");
    }
}
