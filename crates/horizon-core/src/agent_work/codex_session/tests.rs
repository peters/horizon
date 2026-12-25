use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::process::{Pid, getsid};

use super::{name_session, runs_in_session};
use crate::agent_work::{ResumePolicy, WORK_SESSION_ENV, WorkLaunch};
use crate::panel_holder::{self, Launch};
use crate::util::stand_in_program_in;
use crate::{HorizonHome, PanelKind};

fn pid(raw: u32) -> Pid {
    Pid::from_raw(i32::try_from(raw).expect("process id")).expect("process id")
}

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !condition() {
        assert!(Instant::now() < deadline, "waited for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_program_of_a_held_panel_is_in_the_session_that_the_launch_names() {
    let folder = tempfile::Builder::new()
        .prefix("hz-ses")
        .tempdir_in("/tmp")
        .expect("home");
    let home = HorizonHome::from_root(folder.path().to_path_buf());
    let shells = ["/bin/sh", "/bin/bash", "/bin/zsh", "/bin/dash", "/bin/ksh"];
    let program = "/bin/sh -c 'echo \"$HORIZON_WORK_SESSION $$\" > named; mv named ready; exec cat'";
    for (index, shell) in shells.iter().filter(|shell| Path::new(shell).is_file()).enumerate() {
        // The shell starts the program as a child, or the program replaces it.
        for (form, line) in [format!("{program}; true"), format!("exec {program}")]
            .into_iter()
            .enumerate()
        {
            let mut args = ["-ic".to_owned(), line];
            name_session(shell, &mut args);
            let launch = Launch {
                local_id: format!("panel-{index}-{form}"),
                program: (*shell).to_owned(),
                args: args.to_vec(),
                cwd: Some(folder.path().to_path_buf()),
                env: HashMap::from([("HOME".to_owned(), folder.path().display().to_string())]),
                rows: 24,
                cols: 80,
                cell_width: 8,
                cell_height: 17,
            };
            panel_holder::serve_on_a_thread(&home, &launch).expect("holder");
            let ready = folder.path().join("ready");
            wait_until("the program of the panel", || ready.is_file());
            let text = std::fs::read_to_string(&ready).expect("named session");
            std::fs::remove_file(&ready).expect("remove");
            let (session, codex) = text.trim().split_once(' ').expect("session and process");
            let codex = pid(codex.parse().expect("process id"));
            // A program that replaced the shell leads the session of the panel,
            // so "leads its own session" does not tell a daemon from a panel.
            if form == 1 {
                assert_eq!(codex.as_raw_nonzero().to_string(), session, "{shell}");
            }

            // A home restart ends the link and makes a new one.
            for _ in 0..2 {
                let link = panel_holder::linked(&home, &launch.local_id)
                    .expect("link")
                    .expect("holder");
                assert_eq!(link.hello.pid.to_string(), session, "{args:?} through {shell}");
                assert!(runs_in_session(codex, Some(session)), "{args:?} through {shell}");
                for no_name in [None, Some("")] {
                    assert!(runs_in_session(codex, no_name), "a panel from before this rule");
                }
                assert!(!runs_in_session(codex, Some("1")), "the session of another panel");
            }
            panel_holder::close_unshown(&home, &BTreeSet::new()).expect("close");
        }
    }
}

#[test]
fn a_background_process_is_in_no_panel() {
    // Codex starts its background process in a new session without a terminal.
    let mut daemon = Command::new("perl")
        .args(["-MPOSIX=setsid", "-e", "setsid(); exec 'sleep', '60';"])
        .stdin(Stdio::null())
        .spawn()
        .expect("perl");
    let codex = pid(daemon.id());
    wait_until("the new session", || getsid(Some(codex)) == Ok(codex));

    let panel = getsid(None).expect("session").as_raw_nonzero().to_string();
    let answers = [Some(panel.as_str()), Some(""), None].map(|session| runs_in_session(codex, session));
    daemon.kill().expect("end the process of this test");
    daemon.wait().expect("reap");
    assert_eq!(answers, [false; 3]);
    assert!(!runs_in_session(codex, Some(&panel)), "an ended process");
    assert!(!runs_in_session(codex, None), "an ended process");
}

/// The home comes from the environment, so the launch is in a child process.
#[test]
fn only_a_codex_launch_that_reports_names_its_session() {
    let folder = tempfile::tempdir().expect("home");
    let output = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "agent_work::codex_session::tests::launch_child",
            "--nocapture",
        ])
        .env("HORIZON_HOME", folder.path().join("home"))
        .env("HORIZON_CODEX_SESSION_CHILD", folder.path())
        .output()
        .expect("child test");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn launch_child() {
    let Some(folder) = std::env::var_os("HORIZON_CODEX_SESSION_CHILD") else {
        return;
    };
    let folder = Path::new(&folder);
    for name in ["codex", "claude"] {
        stand_in_program_in(folder, name, "").expect("program");
    }
    let start = |kind, shell: &str, line: &str, owned| {
        let policy = ResumePolicy {
            enabled: owned,
            ..ResumePolicy::default()
        };
        let launch = WorkLaunch {
            panel: "panel",
            kind,
            policy: &policy,
            cwd: Some(folder),
            session_id: None,
            default_command: true,
        };
        let mut args = ["-ic".to_owned(), line.to_owned()];
        let mut env = HashMap::from([
            ("PATH".to_owned(), format!("{}:/usr/bin:/bin", folder.display())),
            ("HOME".to_owned(), folder.display().to_string()),
        ]);
        let plan = launch.start(shell, false, owned, &mut args, &mut env);
        (plan.owner.is_some(), args[1].clone())
    };
    assert_eq!(
        start(PanelKind::Codex, "/bin/sh", "codex", false),
        (false, "codex".to_owned()),
        "a launch without the work plugin"
    );
    let plugin = HorizonHome::resolve().agent_work_plugin_dir_for_host(crate::browser::manifest::host_instance());
    for file in ["hooks/hooks.json", ".claude-plugin/plugin.json"] {
        let file = plugin.join(file);
        std::fs::create_dir_all(file.parent().expect("parent")).expect("plugin folder");
        std::fs::write(file, "{}").expect("plugin file");
    }

    let (reports, line) = start(PanelKind::Codex, "/bin/sh", "codex resume thread-7", false);
    assert!(reports);
    assert_eq!(line, format!("{WORK_SESSION_ENV}=$$ codex resume thread-7"));
    let (_, owned) = start(PanelKind::Codex, "/bin/bash", "codex", true);
    assert!(
        owned.starts_with(&format!("{WORK_SESSION_ENV}=$$ exec ")),
        "the owned command keeps the name: {owned}"
    );
    let (reports, line) = start(PanelKind::Codex, "/usr/bin/fish", "codex", false);
    assert!(reports);
    assert_eq!(line, "codex", "fish does not read this form");
    let (reports, line) = start(PanelKind::Claude, "/bin/sh", "claude", false);
    assert!(reports);
    assert!(!line.contains(WORK_SESSION_ENV), "{line}");
}
