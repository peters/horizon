use std::time::{Duration, Instant};

use horizon_sync_protocol::{RepoCloneDestinationState, RepoCloneRefusal, RepoCloneState};

use super::tests::start_req;
use super::{RepoCloneNodeConfig, RepoCloneNodeService};

#[test]
fn sync_repo_clone_start_refuses_a_destination_with_a_parent_dir_part() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut svc = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(dir.path().to_path_buf()),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });

    // `x/../web` can name the folder of a running clone to `web` by another text.
    let alias = format!("{}/x/../web", dir.path().display());
    let refused = svc
        .handle_start(start_req(5, "acme/parking-web", &alias, "Alias", 0), Instant::now())
        .expect("refused parent dir destination");
    assert_eq!(refused.state, RepoCloneState::Refused as i32);
    assert_eq!(refused.refusal, RepoCloneRefusal::Destination as i32);
    assert_eq!(refused.destination_state, RepoCloneDestinationState::InvalidPath as i32);
    assert!(!svc.has_active_work());
}

#[test]
fn sync_repo_clone_start_refuses_a_symlink_alias_of_a_running_destination_with_busy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let slow_git = super::tests::write_executable_script(dir.path(), "slow-git", "#!/bin/sh\nsleep 30\n");
    std::fs::create_dir(dir.path().join("src")).expect("src");
    std::os::unix::fs::symlink(dir.path().join("src"), dir.path().join("link")).expect("symlink");
    let mut svc = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(dir.path().to_path_buf()),
        git_program: Some(slow_git),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });

    let first = dir.path().join("src/web");
    assert!(
        svc.handle_start(
            start_req(1, "acme/web", &first.to_string_lossy(), "Web", 0),
            Instant::now()
        )
        .is_none()
    );
    let started = super::tests::poll_until(&mut svc, Duration::from_secs(3), |o| !o.events.is_empty());
    assert_eq!(started.events[0].state, RepoCloneState::Started as i32);

    // The same folder through a symlink has another text, so only the resolved key finds it.
    let alias = dir.path().join("link/web");
    assert!(
        svc.handle_start(
            start_req(2, "acme/web", &alias.to_string_lossy(), "Web", 0),
            Instant::now()
        )
        .is_none()
    );
    let refused = super::tests::poll_until(&mut svc, Duration::from_secs(3), |o| !o.events.is_empty());
    assert_eq!(refused.events[0].request_id, 2);
    assert_eq!(refused.events[0].state, RepoCloneState::Refused as i32);
    assert_eq!(refused.events[0].refusal, RepoCloneRefusal::Busy as i32);

    let _ = svc.cancel_all_and_wait(Duration::from_secs(2));
}

#[test]
fn sync_repo_clone_probe_reports_the_folder_of_a_running_clone_as_occupied() {
    // A host other than github.com, so the clone always runs the `git` stand-in.
    const SOURCE: &str = "https://git.example.com/acme/web.git";
    let dir = tempfile::tempdir().expect("tempdir");
    // A clone that has written its origin but is not complete: the folder looks like a checkout.
    let slow_git = super::tests::write_executable_script(
        dir.path(),
        "slow-git",
        "#!/bin/sh\n[ \"$1\" = clone ] || exit 1\nfor arg; do dest=\"$arg\"; done\nmkdir -p \"$dest/.git\"\n\
         printf 'ref: refs/heads/main\\n' > \"$dest/.git/HEAD\"\n\
         printf '[remote \"origin\"]\\n\\turl = https://git.example.com/acme/web.git\\n' > \"$dest/.git/config\"\n\
         sleep 30\n",
    );
    std::fs::create_dir(dir.path().join("src")).expect("src");
    std::os::unix::fs::symlink(dir.path().join("src"), dir.path().join("link")).expect("symlink");
    let mut svc = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(dir.path().to_path_buf()),
        git_program: Some(slow_git),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });

    let first = dir.path().join("src/web");
    assert!(
        svc.handle_start(start_req(1, SOURCE, &first.to_string_lossy(), "Web", 0), Instant::now())
            .is_none()
    );
    let started = super::tests::poll_until(&mut svc, Duration::from_secs(3), |o| !o.events.is_empty());
    assert_eq!(started.events[0].state, RepoCloneState::Started as i32);
    let config = first.join(".git/config");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !config.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(config.exists(), "the stand-in clone must write its origin");

    // The same text, and the same folder through a symlink.
    for (id, dest) in [(10, first.clone()), (11, dir.path().join("link/web"))] {
        assert!(
            svc.submit_probe(
                super::tests::probe_req(id, SOURCE, &dest.to_string_lossy()),
                Instant::now()
            )
            .is_none()
        );
        let out = super::tests::poll_until(&mut svc, Duration::from_secs(3), |o| !o.probe_replies.is_empty());
        assert_eq!(out.probe_replies[0].request_id, id);
        assert_eq!(
            out.probe_replies[0].destination_state,
            RepoCloneDestinationState::Occupied as i32,
            "a folder that a clone still writes must not be offered as a checkout"
        );
    }

    let _ = svc.cancel_all_and_wait(Duration::from_secs(2));
}
