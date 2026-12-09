use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use crate::repo_clone::progress::classify_clone_error;
use crate::repo_clone::{
    CloneError, CloneEvent, CloneJob, CloneJobOptions, ClonePhase, CloneProgress, CloneSource, CloneTransport,
    parse_progress_line, resolve_program,
};

#[cfg(unix)]
use super::write_executable_script;

#[test]
fn parses_recorded_git_progress_stderr_lines() {
    assert_eq!(
        parse_progress_line("remote: Counting objects: 100% (42/42), done."),
        Some(CloneProgress {
            phase: ClonePhase::CountingObjects,
            percent: Some(100),
        })
    );
    assert_eq!(
        parse_progress_line("remote: Compressing objects:  50% (10/20)"),
        Some(CloneProgress {
            phase: ClonePhase::CompressingObjects,
            percent: Some(50),
        })
    );
    assert_eq!(
        parse_progress_line("Receiving objects:  62% (124/200), 1.20 MiB | 2.40 MiB/s"),
        Some(CloneProgress {
            phase: ClonePhase::ReceivingObjects,
            percent: Some(62),
        })
    );
    assert_eq!(
        parse_progress_line("Resolving deltas:  85% (85/100)"),
        Some(CloneProgress {
            phase: ClonePhase::ResolvingDeltas,
            percent: Some(85),
        })
    );
    assert_eq!(
        parse_progress_line("Updating files: 100% (30/30), done."),
        Some(CloneProgress {
            phase: ClonePhase::UpdatingFiles,
            percent: Some(100),
        })
    );
    assert_eq!(parse_progress_line("Cloning into '/tmp/repo'..."), None);
}

#[test]
fn classifies_and_sanitizes_clone_stderr() {
    assert_eq!(
        classify_clone_error("fatal: could not read Username for 'https://github.com': terminal prompts disabled"),
        CloneError::AuthRequired
    );
    assert_eq!(
        classify_clone_error("ERROR: Repository not found.\nfatal: Could not read from remote repository."),
        CloneError::NotFound
    );
    assert_eq!(
        classify_clone_error("fatal: destination path '/tmp/x' already exists and is not an empty directory."),
        CloneError::DestinationExists
    );
    assert_eq!(
        classify_clone_error(
            "fatal: unable to access 'https://github.com/acme/web/': Could not resolve host: github.com"
        ),
        CloneError::Network
    );

    let hostile = "\x1b[31mfatal:\x1b[0m bad https://alice:supersecret@github.com/acme/web.git\x07\nline2";
    match classify_clone_error(hostile) {
        CloneError::Other(msg) => {
            assert!(!msg.contains("supersecret"), "secret leaked: {msg}");
            assert!(!msg.contains('\x1b'), "escape leaked: {msg}");
            assert!(!msg.contains('\x07'), "control char leaked: {msg}");
            assert!(msg.contains("https://***@github.com/acme/web.git"), "msg: {msg}");
        }
        other => panic!("expected Other, got {other:?}"),
    }
}

#[test]
fn classifies_an_error_that_comes_after_many_progress_lines() {
    let progress = "Receiving objects:  40% (40/100), 1.00 MiB | 1.00 MiB/s\r".repeat(60);
    let mut stderr = format!("Cloning into 'web'...\n{progress}");
    stderr.push_str("\nerror: RPC failed; curl 56 Recv failure: Connection reset by peer\n");
    stderr.push_str("fatal: early EOF\n");
    assert_eq!(classify_clone_error(&stderr), CloneError::Network);

    let unknown = format!("{progress}\nfatal: fetch-pack: invalid index-pack output\n");
    match classify_clone_error(&unknown) {
        CloneError::Other(msg) => {
            assert!(msg.contains("invalid index-pack output"), "msg: {msg}");
            assert!(!msg.contains("Receiving objects"), "msg: {msg}");
        }
        other => panic!("expected Other, got {other:?}"),
    }
}

#[test]
fn only_the_job_that_made_the_destination_removes_it() {
    use crate::repo_clone::job::CreatedDestinationGuard;

    let dir = tempfile::tempdir().expect("tempdir");
    let destination = dir.path().join("web");

    let first = CreatedDestinationGuard::capture(&destination).expect("first job");
    assert!(destination.is_dir(), "the first job makes the folder");
    let second = CreatedDestinationGuard::capture(&destination).expect("second job sees an empty folder");

    second.cleanup_if_created();
    assert!(destination.is_dir(), "a job that did not make the folder leaves it");
    first.cleanup_if_created();
    assert!(!destination.exists(), "the job that made the folder removes it");

    let existing = dir.path().join("existing");
    fs::create_dir(&existing).expect("existing folder");
    let guard = CreatedDestinationGuard::capture(&existing).expect("empty folder is accepted");
    guard.cleanup_if_created();
    assert!(existing.is_dir(), "a folder from before the job stays");
}

#[test]
fn a_job_makes_missing_parent_folders_and_removes_only_the_empty_ones_it_made() {
    use crate::repo_clone::job::CreatedDestinationGuard;

    let dir = tempfile::tempdir().expect("tempdir");
    let work = dir.path().join("work");
    let destination = work.join("team").join("web");

    let guard = CreatedDestinationGuard::capture(&destination).expect("job makes the parents");
    assert!(destination.is_dir(), "the job makes the destination and both parents");
    guard.cleanup_if_created();
    assert!(!work.exists(), "cleanup removes the parents that the job made");

    let keep = work.join("team").join("notes.txt");
    let guard = CreatedDestinationGuard::capture(&destination).expect("job makes the parents again");
    fs::write(&keep, "x").expect("another file in a made parent");
    guard.cleanup_if_created();
    assert!(!destination.exists(), "the destination goes");
    assert!(keep.is_file(), "a parent that holds another file stays");

    let blocked = dir.path().join("a-file");
    fs::write(&blocked, "x").expect("file in the way");
    assert!(CreatedDestinationGuard::capture(&blocked.join("sub").join("web")).is_err());
    assert!(!blocked.join("sub").exists());
}

#[test]
fn batch_mode_ssh_is_used_only_when_the_person_chose_no_ssh_command() {
    use std::ffi::OsString;

    use crate::repo_clone::prompts::person_chose_ssh_command;

    let none = |_: &str| None;
    assert!(!person_chose_ssh_command(none, || false));
    assert!(person_chose_ssh_command(none, || true));
    for name in ["GIT_SSH_COMMAND", "GIT_SSH"] {
        let env = |asked: &str| (asked == name).then(|| OsString::from("my-ssh"));
        assert!(person_chose_ssh_command(env, || panic!(
            "the configuration is not read"
        )));
    }
    let empty = |_: &str| Some(OsString::new());
    assert!(!person_chose_ssh_command(empty, || false));
}

#[cfg(unix)]
#[test]
fn core_ssh_command_probe_tells_set_unset_and_unknown_apart() {
    use std::sync::atomic::AtomicBool;

    use crate::repo_clone::prompts::{ConfigState, core_ssh_command_state};

    let dir = tempfile::tempdir().expect("tempdir");
    let cancel = AtomicBool::new(false);
    let set = write_executable_script(dir.path(), "git-set", "#!/bin/sh\necho 'ssh -i key'\nexit 0\n");
    let unset = write_executable_script(dir.path(), "git-unset", "#!/bin/sh\nexit 1\n");
    let broken = write_executable_script(dir.path(), "git-broken", "#!/bin/sh\necho bad >&2\nexit 128\n");
    assert_eq!(core_ssh_command_state(&set, &cancel), ConfigState::Set);
    assert_eq!(core_ssh_command_state(&unset, &cancel), ConfigState::Unset);
    assert_eq!(core_ssh_command_state(&broken, &cancel), ConfigState::Unknown);
    assert_eq!(
        core_ssh_command_state(&dir.path().join("no-such-git"), &cancel),
        ConfigState::Unknown
    );
}

#[test]
fn clones_local_bare_repository_through_test_constructor() {
    let Some(git) = resolve_program("git") else {
        eprintln!("skipping local git clone test: git is not installed");
        return;
    };

    let temp = tempfile::tempdir().expect("tempdir");
    let bare = temp.path().join("origin.git");
    let seed = temp.path().join("seed");
    let dest = temp.path().join("cloned");

    run_git(&git, temp.path(), &["init", "--bare", &bare.to_string_lossy()]);
    run_git(&git, temp.path(), &["init", &seed.to_string_lossy()]);
    fs::write(seed.join("README.md"), "hello horizon\n").expect("write readme");
    run_git(&git, &seed, &["config", "user.email", "test@example.invalid"]);
    run_git(&git, &seed, &["config", "user.name", "Test User"]);
    run_git(&git, &seed, &["add", "README.md"]);
    run_git(&git, &seed, &["commit", "-m", "initial"]);
    run_git(&git, &seed, &["remote", "add", "origin", &bare.to_string_lossy()]);
    run_git(&git, &seed, &["push", "origin", "HEAD"]);

    let job = CloneJob::start_local_for_test(
        bare,
        dest.clone(),
        CloneJobOptions {
            git_program: Some(git),
            ..CloneJobOptions::default()
        },
    );

    let mut done_path = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match job.recv_timeout(Duration::from_secs(2)) {
            Ok(CloneEvent::Progress(_)) => {}
            Ok(CloneEvent::Done(path)) => {
                done_path = Some(path);
                break;
            }
            Ok(other) => panic!("unexpected event: {other:?}"),
            Err(error) => panic!("clone channel error: {error}"),
        }
    }

    assert_eq!(done_path, Some(dest.clone()));
    assert_eq!(
        fs::read_to_string(dest.join("README.md")).expect("cloned readme"),
        "hello horizon\n"
    );
}

#[cfg(unix)]
#[test]
fn cancel_and_wait_kills_process_group_removes_folder_and_sends_cancelled() {
    use crate::process::is_alive;

    let temp = tempfile::tempdir().expect("tempdir");
    let dest = temp.path().join("created-by-job");
    let pid_file = temp.path().join("clone-child.pid");
    let fake_git = write_executable_script(
        temp.path(),
        "fake-git-cancel",
        &format!(
            "#!/bin/sh\nmkdir -p \"{}\"\nsleep 30 &\necho $! > \"{}\"\nwait\n",
            dest.display(),
            pid_file.display()
        ),
    );

    let source = CloneSource::from_parts("github.com", "acme", "parking-web", CloneTransport::Https).expect("source");
    let mut job = CloneJob::start_with_options(
        source,
        dest.clone(),
        CloneJobOptions {
            git_program: Some(fake_git),
            ..CloneJobOptions::default()
        },
    );

    wait_for_file(&pid_file, Duration::from_secs(2));
    assert!(dest.exists(), "fake git should have created destination");
    job.cancel_and_wait();

    assert_eq!(
        job.recv_timeout(Duration::from_secs(1)).expect("cancelled event"),
        CloneEvent::Failed(CloneError::Cancelled)
    );
    assert!(!dest.exists(), "cancel must remove folder created by this job");
    if let Ok(content) = fs::read_to_string(&pid_file)
        && let Ok(pid) = content.trim().parse::<u32>()
    {
        assert!(!is_alive(pid), "child pid {pid} must be dead after cancel");
    }
}

#[cfg(unix)]
#[test]
fn bounded_cancel_reports_a_timeout_then_finishes_cleanup_within_a_longer_bound() {
    use crate::process::is_alive;

    let temp = tempfile::tempdir().expect("tempdir");
    let dest = temp.path().join("exit-dest");
    let pid_file = temp.path().join("exit.pid");
    // The script ignores SIGTERM, so cleanup needs the grace period and then SIGKILL.
    let fake_git = write_executable_script(
        temp.path(),
        "fake-git-exit",
        &format!(
            "#!/bin/sh\ntrap '' TERM\nmkdir -p \"{}\"\nsleep 30 &\necho $! > \"{}\"\nwait\n",
            dest.display(),
            pid_file.display()
        ),
    );

    let source = CloneSource::from_parts("github.com", "acme", "parking-web", CloneTransport::Https).expect("source");
    let mut job = CloneJob::start_with_options(
        source,
        dest.clone(),
        CloneJobOptions {
            git_program: Some(fake_git),
            ..CloneJobOptions::default()
        },
    );
    wait_for_file(&pid_file, Duration::from_secs(2));
    assert!(dest.exists(), "fake git should have created destination");

    let start = Instant::now();
    assert!(
        !job.cancel_and_wait_for(Duration::from_millis(20)),
        "a wait shorter than the grace period must report a timeout"
    );
    assert!(
        start.elapsed() < Duration::from_millis(150),
        "the short wait must stay bounded"
    );

    assert!(
        job.cancel_and_wait_for(Duration::from_secs(5)),
        "the worker must finish cleanup within the longer bound"
    );
    assert!(
        !dest.exists(),
        "bounded cancel must remove the folder that the job created"
    );
    if let Ok(content) = fs::read_to_string(&pid_file)
        && let Ok(pid) = content.trim().parse::<u32>()
    {
        assert!(!is_alive(pid), "child pid {pid} must be dead after the bounded cancel");
    }
    assert!(
        job.cancel_and_wait_for(Duration::ZERO),
        "a finished job reports success at once"
    );
}

#[cfg(unix)]
#[test]
fn drop_and_cancel_do_not_block_caller_while_worker_cleans_up() {
    use crate::process::is_alive;

    let temp = tempfile::tempdir().expect("tempdir");
    let dest = temp.path().join("slow-kill-dest");
    let pid_file = temp.path().join("slow-kill.pid");
    // Trap SIGTERM so the worker must wait the 200 ms grace period before SIGKILL.
    let fake_git = write_executable_script(
        temp.path(),
        "fake-git-trap-term",
        &format!(
            "#!/bin/sh\ntrap '' TERM\nmkdir -p \"{}\"\nsleep 30 &\necho $! > \"{}\"\nwait\n",
            dest.display(),
            pid_file.display()
        ),
    );

    let source = CloneSource::from_parts("github.com", "acme", "parking-web", CloneTransport::Https).expect("source");
    let job = CloneJob::start_with_options(
        source,
        dest.clone(),
        CloneJobOptions {
            git_program: Some(fake_git),
            ..CloneJobOptions::default()
        },
    );

    wait_for_file(&pid_file, Duration::from_secs(2));
    assert!(dest.exists(), "fake git should have created destination");

    let start = Instant::now();
    job.cancel();
    drop(job);
    let drop_elapsed = start.elapsed();
    assert!(
        drop_elapsed < Duration::from_millis(80),
        "cancel and drop must not block the caller (took {drop_elapsed:?})"
    );

    // Worker still finishes killing the process group and removing the folder.
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && dest.exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!dest.exists(), "worker must remove created folder after drop");
    if let Ok(content) = fs::read_to_string(&pid_file)
        && let Ok(pid) = content.trim().parse::<u32>()
    {
        let pid_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < pid_deadline && is_alive(pid) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!is_alive(pid), "child pid {pid} must be dead after worker cleanup");
    }
}

#[cfg(unix)]
#[test]
fn closed_stderr_does_not_busy_spin_wait_loop() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dest = temp.path().join("closed-stderr-repo");
    let fake_git = write_executable_script(
        temp.path(),
        "fake-git-close-stderr",
        &format!(
            "#!/bin/sh\nexec 2>&-\nsleep 0.25\nmkdir -p \"{}\"\nexit 0\n",
            dest.display()
        ),
    );

    let source = CloneSource::from_parts("github.com", "acme", "parking-web", CloneTransport::Https).expect("source");
    let job = CloneJob::start_with_options(
        source,
        dest.clone(),
        CloneJobOptions {
            git_program: Some(fake_git),
            ..CloneJobOptions::default()
        },
    );

    assert_eq!(
        job.recv_timeout(Duration::from_secs(5)).expect("done event"),
        CloneEvent::Done(dest)
    );
    let polls = job.wait_poll_count();
    assert!(
        polls < 50,
        "wait loop spun after stderr closed: recorded {polls} polls in ~250 ms"
    );
}

#[cfg(unix)]
#[test]
fn failure_removes_created_folder_but_never_removes_preexisting_folder() {
    let temp = tempfile::tempdir().expect("tempdir");

    // Case 1: folder created during clone is removed on failure.
    let created_dest = temp.path().join("partial");
    let fail_script = write_executable_script(
        temp.path(),
        "fake-git-fail",
        &format!(
            "#!/bin/sh\nmkdir -p \"{}\"\necho 'fatal: bad https://user:secret@github.com/acme/web.git' >&2\nexit 128\n",
            created_dest.display()
        ),
    );
    let source = CloneSource::from_parts("github.com", "acme", "parking-web", CloneTransport::Https).expect("source");
    let job = CloneJob::start_with_options(
        source.clone(),
        created_dest.clone(),
        CloneJobOptions {
            git_program: Some(fail_script),
            ..CloneJobOptions::default()
        },
    );
    let event = job.recv_timeout(Duration::from_secs(5)).expect("event");
    match event {
        CloneEvent::Failed(CloneError::Other(msg)) => assert!(!msg.contains("secret")),
        other => panic!("expected Failed(Other), got {other:?}"),
    }
    assert!(!created_dest.exists(), "partial folder created by job must be removed");

    // Case 1b: parent folders that the job made are removed with the destination.
    let new_parent = temp.path().join("new-team");
    let nested_dest = new_parent.join("deeper").join("web");
    let fail_nested = write_executable_script(
        temp.path(),
        "fake-git-fail-nested",
        "#!/bin/sh\necho 'fatal: network is unreachable' >&2\nexit 128\n",
    );
    let nested_job = CloneJob::start_with_options(
        source.clone(),
        nested_dest.clone(),
        CloneJobOptions {
            git_program: Some(fail_nested),
            ..CloneJobOptions::default()
        },
    );
    assert_eq!(
        nested_job.recv_timeout(Duration::from_secs(5)).expect("event"),
        CloneEvent::Failed(CloneError::Network)
    );
    assert!(!new_parent.exists(), "parent folders made by the job must be removed");

    // Case 2: pre-existing empty folder is NEVER removed on failure.
    let existing_dest = temp.path().join("existing-empty");
    fs::create_dir(&existing_dest).expect("mkdir existing");
    let fail_existing = write_executable_script(
        temp.path(),
        "fake-git-fail-existing",
        "#!/bin/sh\necho 'fatal: network is unreachable' >&2\nexit 128\n",
    );
    let job2 = CloneJob::start_with_options(
        source,
        existing_dest.clone(),
        CloneJobOptions {
            git_program: Some(fail_existing),
            ..CloneJobOptions::default()
        },
    );
    assert_eq!(
        job2.recv_timeout(Duration::from_secs(5)).expect("event"),
        CloneEvent::Failed(CloneError::Network)
    );
    assert!(existing_dest.is_dir(), "pre-existing folder must never be removed");
}

#[cfg(unix)]
#[test]
fn reports_stalled_after_inactivity_and_prefers_gh_when_enabled() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dest = temp.path().join("stalled-repo");
    let args_file = temp.path().join("gh-args.txt");
    let env_file = temp.path().join("gh-env.txt");
    let fake_gh = write_executable_script(
        temp.path(),
        "fake-gh-clone",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\nprintf 'PROMPT=%s\\nASKPASS=%s\\n' \"$GIT_TERMINAL_PROMPT\" \"$SSH_ASKPASS_REQUIRE\" > \"{}\"\nsleep 0.35\nmkdir -p \"{}\"\nexit 0\n",
            args_file.display(),
            env_file.display(),
            dest.display()
        ),
    );

    let source = CloneSource::from_parts("github.com", "acme", "parking-web", CloneTransport::Https).expect("source");
    let job = CloneJob::start_with_options(
        source,
        dest.clone(),
        CloneJobOptions {
            use_gh_for_github: true,
            gh_program: Some(fake_gh),
            git_program: None,
            stall_timeout: Duration::from_millis(120),
        },
    );

    let mut saw_stalled = false;
    let mut saw_done = false;
    for _ in 0..8 {
        match job.recv_timeout(Duration::from_secs(5)).expect("event") {
            CloneEvent::Stalled => saw_stalled = true,
            CloneEvent::Done(path) => {
                assert_eq!(path, dest);
                saw_done = true;
                break;
            }
            CloneEvent::Progress(_) => {}
            CloneEvent::Failed(err) => panic!("unexpected failure: {err}"),
        }
    }
    assert!(saw_stalled, "expected Stalled event during silent wait");
    assert!(saw_done, "expected Done event after fake gh exits");

    let args = fs::read_to_string(&args_file).expect("read args");
    let lines: Vec<&str> = args.lines().collect();
    assert_eq!(
        lines,
        vec![
            "repo",
            "clone",
            "acme/parking-web",
            &dest.to_string_lossy(),
            "--",
            "--progress"
        ]
    );
    let env_text = fs::read_to_string(&env_file).expect("read env");
    assert!(env_text.contains("PROMPT=0"));
    assert!(env_text.contains("ASKPASS=never"));
}

fn run_git(git: &PathBuf, cwd: &std::path::Path, args: &[&str]) {
    let status = Command::new(git).current_dir(cwd).args(args).status().expect("run git");
    assert!(status.success(), "git {args:?} failed with {status}");
}

#[cfg(unix)]
fn wait_for_file(path: &PathBuf, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if fs::read_to_string(path).is_ok_and(|content| !content.trim().is_empty()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for {}", path.display());
}
