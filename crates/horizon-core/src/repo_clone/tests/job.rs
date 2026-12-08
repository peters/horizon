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
