use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_REPO_CLONE_V1, DeviceRole, EnvelopePayload, Hello, MAX_REPO_CLONE_ERROR_DETAIL_CHARS,
    MAX_REPO_SEARCH_RESULTS, PROTOCOL_VERSION, RepoCloneCancel, RepoCloneDestinationState, RepoCloneErrorKind,
    RepoCloneEvent, RepoClonePhase, RepoCloneProbeOutcome, RepoCloneProbeRequest, RepoCloneRefusal, RepoCloneStart,
    RepoCloneState, RepoSearchRequest, RepoSearchStatus, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
};
use tempfile::TempDir;
use tungstenite::client::IntoClientRequest as _;
use tungstenite::http::HeaderValue;

use super::mapping::{map_clone_error, map_clone_phase, map_destination_state, map_gh_error, map_gh_status};
use super::{PROGRESS_MIN_INTERVAL, RepoCloneNodeConfig, RepoCloneNodeService, RepoClonePollOutput};
use crate::repo_clone::{
    CloneError, ClonePhase, CloneSource, CloneTransport, DestinationError, DestinationState, GhError, GhStatus,
};

#[cfg(unix)]
pub(in crate::sync) fn write_executable_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join(name);
    fs::write(&path, body).expect("write script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod script");
    path
}

fn search_req(id: u64, query: &str) -> RepoSearchRequest {
    RepoSearchRequest {
        node_id: "home-1".into(),
        request_id: id,
        query: query.into(),
    }
}

pub(super) fn probe_req(id: u64, source: &str, destination: &str) -> RepoCloneProbeRequest {
    RepoCloneProbeRequest {
        node_id: "home-1".into(),
        request_id: id,
        source: source.into(),
        destination: destination.into(),
    }
}

pub(super) fn start_req(id: u64, source: &str, destination: &str, ws_name: &str, color_idx: u32) -> RepoCloneStart {
    RepoCloneStart {
        node_id: "home-1".into(),
        request_id: id,
        source: source.into(),
        destination: destination.into(),
        workspace_name: ws_name.into(),
        color_idx,
    }
}

pub(super) fn poll_until<F>(svc: &mut RepoCloneNodeService, timeout: Duration, mut pred: F) -> RepoClonePollOutput
where
    F: FnMut(&RepoClonePollOutput) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut combined = RepoClonePollOutput::default();
    while Instant::now() < deadline {
        let step = svc.poll(Instant::now());
        combined.probe_replies.extend(step.probe_replies);
        combined.events.extend(step.events);
        combined.workspace_requests.extend(step.workspace_requests);
        if pred(&combined) {
            return combined;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    combined
}

#[test]
fn sync_repo_clone_mapping_covers_gh_and_destination() {
    assert_eq!(map_gh_status(&GhStatus::Ready), RepoSearchStatus::Ok);
    assert_eq!(map_gh_status(&GhStatus::NotInstalled), RepoSearchStatus::GhMissing);
    assert_eq!(map_gh_status(&GhStatus::NotSignedIn), RepoSearchStatus::GhSignedOut);
    assert_eq!(
        map_gh_status(&GhStatus::Unknown("offline".into())),
        RepoSearchStatus::GhFailed
    );

    assert_eq!(map_gh_error(&GhError::NotInstalled), RepoSearchStatus::GhMissing);
    assert_eq!(map_gh_error(&GhError::NotSignedIn), RepoSearchStatus::GhSignedOut);
    assert_eq!(map_gh_error(&GhError::TimedOut), RepoSearchStatus::GhFailed);
    assert_eq!(map_gh_error(&GhError::OutputTooLarge), RepoSearchStatus::GhFailed);
    assert_eq!(map_gh_error(&GhError::InvalidJson), RepoSearchStatus::GhFailed);
    assert_eq!(map_gh_error(&GhError::Cancelled), RepoSearchStatus::GhFailed);
    assert_eq!(
        map_gh_error(&GhError::CommandFailed("err".into())),
        RepoSearchStatus::GhFailed
    );

    let src = CloneSource::from_parts("github.com", "acme", "parking-web", CloneTransport::Https).expect("src");
    let same = CloneSource::from_parts("github.com", "ACME", "parking-web", CloneTransport::Ssh).expect("same");
    let other = CloneSource::from_parts("github.com", "acme", "other-app", CloneTransport::Https).expect("other");

    assert_eq!(
        map_destination_state(&src, &Ok(DestinationState::Free)),
        RepoCloneDestinationState::Free
    );
    assert_eq!(
        map_destination_state(&src, &Ok(DestinationState::EmptyFolder)),
        RepoCloneDestinationState::EmptyFolder
    );
    assert_eq!(
        map_destination_state(&src, &Ok(DestinationState::ExistingCheckoutOf(same))),
        RepoCloneDestinationState::ExistingSameRepo
    );
    assert_eq!(
        map_destination_state(&src, &Ok(DestinationState::ExistingCheckoutOf(other))),
        RepoCloneDestinationState::ExistingOtherRepo
    );
    assert_eq!(
        map_destination_state(&src, &Ok(DestinationState::Occupied)),
        RepoCloneDestinationState::Occupied
    );
    for err in [
        DestinationError::NotAbsolute,
        DestinationError::InvalidName,
        DestinationError::InsideGitDir,
        DestinationError::ParentNotDirectory,
        DestinationError::ParentNotCreatable,
        DestinationError::Io("io".into()),
    ] {
        assert_eq!(
            map_destination_state(&src, &Err(err)),
            RepoCloneDestinationState::InvalidPath
        );
    }
}

#[test]
fn sync_repo_clone_mapping_covers_phase_and_errors() {
    assert_eq!(
        map_clone_phase(ClonePhase::CountingObjects),
        RepoClonePhase::CountingObjects
    );
    assert_eq!(
        map_clone_phase(ClonePhase::CompressingObjects),
        RepoClonePhase::CompressingObjects
    );
    assert_eq!(
        map_clone_phase(ClonePhase::ReceivingObjects),
        RepoClonePhase::ReceivingObjects
    );
    assert_eq!(
        map_clone_phase(ClonePhase::ResolvingDeltas),
        RepoClonePhase::ResolvingDeltas
    );
    assert_eq!(
        map_clone_phase(ClonePhase::UpdatingFiles),
        RepoClonePhase::UpdatingFiles
    );

    assert_eq!(map_clone_error(&CloneError::Cancelled), None);
    assert_eq!(
        map_clone_error(&CloneError::AuthRequired),
        Some((RepoCloneErrorKind::AuthRequired, String::new()))
    );
    assert_eq!(
        map_clone_error(&CloneError::NotFound),
        Some((RepoCloneErrorKind::NotFound, String::new()))
    );
    assert_eq!(
        map_clone_error(&CloneError::DestinationExists),
        Some((RepoCloneErrorKind::DestinationExists, String::new()))
    );
    assert_eq!(
        map_clone_error(&CloneError::Network),
        Some((RepoCloneErrorKind::Network, String::new()))
    );
    let long_other = CloneError::Other(format!("line1\nline2 {}", "x".repeat(300)));
    let (kind, detail) = map_clone_error(&long_other).expect("other error");
    assert_eq!(kind, RepoCloneErrorKind::Other);
    assert!(!detail.contains('\n'));
    assert!(detail.chars().count() <= MAX_REPO_CLONE_ERROR_DETAIL_CHARS);
}

#[cfg(unix)]
#[test]
fn sync_repo_clone_search_loading_then_ok_ranking_cap_local_path_and_refresh_age() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    let checkout_dir = home.join("github/parking-web");
    fs::create_dir_all(checkout_dir.join(".git")).expect("git dir");
    fs::write(
        checkout_dir.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://github.com/acme/parking-web.git\n",
    )
    .expect("git config");

    // Generate 60 repos so we verify the 50-row cap and `truncated = true`.
    let mut json_rows = Vec::new();
    json_rows.push(
        r#"{"full_name":"acme/parking-web","description":"Parking web","private":true,"pushed_at":"2026-06-10T00:00:00Z","fork":false}"#
            .to_owned(),
    );
    for idx in 0..59 {
        json_rows.push(format!(
            r#"{{"full_name":"acme/app-{idx:02}","description":"Service {idx}","private":false,"pushed_at":"2026-06-01T00:{idx:02}:00Z","fork":false}}"#
        ));
    }
    let json_path = dir.path().join("repos.json");
    fs::write(&json_path, format!("[{}]", json_rows.join(","))).expect("write json");

    let fake_gh = write_executable_script(
        dir.path(),
        "fake-gh",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"config\" ]; then echo https; exit 0; fi\ncat \"{}\"\n",
            json_path.display()
        ),
    );

    let mut svc = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(home.clone()),
        gh_program: Some(fake_gh),
        repo_list_ttl: Some(Duration::from_millis(80)),
        ..RepoCloneNodeConfig::default()
    });

    let t0 = Instant::now();
    let first = svc.handle_search(search_req(1, ""), t0);
    assert_eq!(first.status, RepoSearchStatus::Loading as i32);
    assert!(first.rows.is_empty());

    // Wait for both repo list and checkout index to finish.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut ok_reply = None;
    while Instant::now() < deadline {
        svc.poll(Instant::now());
        if !svc.has_active_work() {
            let reply = svc.handle_search(search_req(2, ""), Instant::now());
            if reply.status == RepoSearchStatus::Ok as i32 {
                ok_reply = Some(reply);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let reply = ok_reply.expect("search ok reply");
    assert_eq!(reply.rows.len(), MAX_REPO_SEARCH_RESULTS);
    assert!(reply.truncated);
    assert_eq!(reply.rows[0].name_with_owner, "acme/parking-web");
    assert!(reply.rows[0].is_private);
    // The temp folder is behind a symlink on macOS, so both sides are made canonical.
    assert_eq!(
        fs::canonicalize(&reply.rows[0].local_path).expect("canon local path"),
        fs::canonicalize(&checkout_dir).expect("canon")
    );

    // Filtered query ranks matching row first without truncation.
    let filtered = svc.handle_search(search_req(3, "parking"), Instant::now());
    assert_eq!(filtered.status, RepoSearchStatus::Ok as i32);
    assert!(!filtered.truncated);
    assert_eq!(filtered.rows.len(), 1);
    assert_eq!(filtered.rows[0].name_with_owner, "acme/parking-web");

    // After TTL expires, next search triggers a refresh and returns LOADING.
    let after_ttl = Instant::now() + Duration::from_millis(150);
    let refresh = svc.handle_search(search_req(4, ""), after_ttl);
    assert_eq!(refresh.status, RepoSearchStatus::Loading as i32);
}

#[cfg(unix)]
#[test]
fn sync_repo_clone_search_reports_gh_missing_signed_out_and_failed() {
    let dir = TempDir::new().expect("tempdir");

    // Missing gh
    let mut svc_missing = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(dir.path().to_path_buf()),
        gh_program: Some(dir.path().join("no-such-gh")),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });
    assert_eq!(
        svc_missing.handle_search(search_req(1, ""), Instant::now()).status,
        RepoSearchStatus::Loading as i32
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && svc_missing.has_active_work() {
        svc_missing.poll(Instant::now());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        svc_missing.handle_search(search_req(2, ""), Instant::now()).status,
        RepoSearchStatus::GhMissing as i32
    );

    // Signed out gh
    let signed_out_gh = write_executable_script(
        dir.path(),
        "gh-signed-out",
        "#!/bin/sh\necho 'You are not logged into any GitHub hosts. Run gh auth login.' >&2\nexit 1\n",
    );
    let mut svc_signed_out = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(dir.path().to_path_buf()),
        gh_program: Some(signed_out_gh),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });
    assert_eq!(
        svc_signed_out.handle_search(search_req(1, ""), Instant::now()).status,
        RepoSearchStatus::Loading as i32
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && svc_signed_out.has_active_work() {
        svc_signed_out.poll(Instant::now());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        svc_signed_out.handle_search(search_req(2, ""), Instant::now()).status,
        RepoSearchStatus::GhSignedOut as i32
    );

    // Generic failed gh
    let failed_gh = write_executable_script(dir.path(), "gh-fail", "#!/bin/sh\necho 'boom' >&2\nexit 1\n");
    let mut svc_failed = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(dir.path().to_path_buf()),
        gh_program: Some(failed_gh),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });
    assert_eq!(
        svc_failed.handle_search(search_req(1, ""), Instant::now()).status,
        RepoSearchStatus::Loading as i32
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && svc_failed.has_active_work() {
        svc_failed.poll(Instant::now());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        svc_failed.handle_search(search_req(2, ""), Instant::now()).status,
        RepoSearchStatus::GhFailed as i32
    );
}

#[test]
fn sync_repo_clone_probe_suggests_destination_and_maps_all_states() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    let github_root = home.join("github");
    fs::create_dir_all(&github_root).expect("github root");

    let empty_dir = home.join("empty-dir");
    fs::create_dir_all(&empty_dir).expect("empty dir");

    let same_repo = home.join("same-repo");
    fs::create_dir_all(same_repo.join(".git")).expect("same git");
    fs::write(
        same_repo.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://github.com/acme/parking-web.git\n",
    )
    .expect("same config");

    let other_repo = home.join("other-repo");
    fs::create_dir_all(other_repo.join(".git")).expect("other git");
    fs::write(
        other_repo.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://github.com/acme/other-app.git\n",
    )
    .expect("other config");

    let occupied = home.join("occupied-file");
    fs::write(&occupied, b"data").expect("occupied");

    let mut svc = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(home.clone()),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });

    // Invalid source returns immediately.
    let invalid = svc
        .submit_probe(probe_req(1, "--upload-pack=evil", ""), Instant::now())
        .expect("immediate invalid source");
    assert_eq!(invalid.outcome, RepoCloneProbeOutcome::InvalidSource as i32);

    // Empty destination suggests ~/github/<repo> and reports FREE.
    assert!(
        svc.submit_probe(probe_req(2, "acme/parking-web", ""), Instant::now())
            .is_none()
    );
    // Explicit destinations for every remaining state.
    let cases = [
        (
            3,
            empty_dir.to_string_lossy().into_owned(),
            RepoCloneDestinationState::EmptyFolder,
        ),
        (
            4,
            same_repo.to_string_lossy().into_owned(),
            RepoCloneDestinationState::ExistingSameRepo,
        ),
        (
            5,
            other_repo.to_string_lossy().into_owned(),
            RepoCloneDestinationState::ExistingOtherRepo,
        ),
        (
            6,
            occupied.to_string_lossy().into_owned(),
            RepoCloneDestinationState::Occupied,
        ),
        (
            7,
            occupied.join("no/parent/repo").to_string_lossy().into_owned(),
            RepoCloneDestinationState::InvalidPath,
        ),
    ];
    for (id, dest, _) in &cases {
        assert!(
            svc.submit_probe(probe_req(*id, "acme/parking-web", dest), Instant::now())
                .is_none()
        );
    }

    let out = poll_until(&mut svc, Duration::from_secs(3), |o| o.probe_replies.len() == 6);
    assert_eq!(out.probe_replies.len(), 6);

    let suggested = out
        .probe_replies
        .iter()
        .find(|r| r.request_id == 2)
        .expect("suggested reply");
    assert_eq!(suggested.outcome, RepoCloneProbeOutcome::Ok as i32);
    assert_eq!(suggested.host, "github.com");
    assert_eq!(suggested.name_with_owner, "acme/parking-web");
    assert_eq!(suggested.destination, github_root.join("parking-web").to_string_lossy());
    assert_eq!(suggested.destination_state, RepoCloneDestinationState::Free as i32);

    for (id, _, expected_state) in &cases {
        let reply = out
            .probe_replies
            .iter()
            .find(|r| r.request_id == *id)
            .expect("probe reply");
        assert_eq!(reply.outcome, RepoCloneProbeOutcome::Ok as i32);
        assert_eq!(reply.destination_state, *expected_state as i32);
    }
}

#[cfg(unix)]
#[test]
fn sync_repo_clone_start_refusals_progress_rate_and_done_events() {
    let dir = TempDir::new().expect("tempdir");
    let occupied = dir.path().join("occupied");
    fs::write(&occupied, b"hi").expect("occupied");

    // Fake git that emits 8 rapid progress lines then succeeds.
    let fast_progress_git = write_executable_script(
        dir.path(),
        "fake-git-progress",
        r#"#!/bin/sh
echo "Receiving objects:  10% (10/100)" >&2
echo "Receiving objects:  20% (20/100)" >&2
echo "Receiving objects:  50% (50/100)" >&2
echo "Receiving objects:  80% (80/100)" >&2
sleep 0.30
echo "Receiving objects: 100% (100/100), done." >&2
sleep 0.05
exit 0
"#,
    );

    let mut svc = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(dir.path().to_path_buf()),
        git_program: Some(fast_progress_git),
        workspace_create_timeout: Some(Duration::from_millis(80)),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });

    // Invalid source refused immediately.
    let bad_src = svc
        .handle_start(
            start_req(1, "file:///etc/passwd", &dir.path().join("a").to_string_lossy(), "A", 0),
            Instant::now(),
        )
        .expect("refused invalid source");
    assert_eq!(bad_src.state, RepoCloneState::Refused as i32);
    assert_eq!(bad_src.refusal, RepoCloneRefusal::InvalidSource as i32);

    // Occupied destination refused after worker destination check.
    assert!(
        svc.handle_start(
            start_req(2, "acme/parking-web", &occupied.to_string_lossy(), "Occ", 0),
            Instant::now()
        )
        .is_none()
    );
    let refused = poll_until(&mut svc, Duration::from_secs(2), |o| !o.events.is_empty());
    assert_eq!(refused.events[0].state, RepoCloneState::Refused as i32);
    assert_eq!(refused.events[0].refusal, RepoCloneRefusal::Destination as i32);
    assert_eq!(
        refused.events[0].destination_state,
        RepoCloneDestinationState::Occupied as i32
    );

    // Real clone flow: STARTED -> throttled PROGRESS -> workspace request -> DONE with workspace_id.
    let dest = dir.path().join("parking-web");
    assert!(
        svc.handle_start(
            start_req(3, "acme/parking-web", &dest.to_string_lossy(), "Parking", 2),
            Instant::now()
        )
        .is_none()
    );
    let ProgressCollectResult {
        saw_started,
        progress_times,
        ws_req,
    } = collect_progress_and_ws_request(&mut svc, Duration::from_secs(5));
    assert!(saw_started, "expected STARTED event");
    assert!(
        progress_times.len() <= 3,
        "progress must be rate-limited to <= 4/s, got {}",
        progress_times.len()
    );
    for pair in progress_times.windows(2) {
        assert!(
            pair[1].0.saturating_duration_since(pair[0].0) >= PROGRESS_MIN_INTERVAL,
            "two PROGRESS events arrived faster than 250 ms"
        );
    }
    let ws_req = ws_req.expect("workspace request on Done");
    assert_eq!(ws_req.request_id, 3);
    assert_eq!(ws_req.workspace_name, "Parking");
    assert_eq!(ws_req.color_idx, 2);
    assert_eq!(ws_req.cwd, dest.to_string_lossy());

    let done = svc
        .complete_workspace(3, Some("ws-created-1"))
        .expect("done event with workspace_id");
    assert_eq!(done.state, RepoCloneState::Done as i32);
    assert_eq!(done.workspace_id, "ws-created-1");
    assert_eq!(done.destination, dest.to_string_lossy());

    // When workspace creation times out, DONE still goes out with empty workspace_id.
    let dest2 = dir.path().join("parking-web-2");
    assert!(
        svc.handle_start(
            start_req(4, "acme/parking-web", &dest2.to_string_lossy(), "Parking 2", 0),
            Instant::now()
        )
        .is_none()
    );
    let out2 = poll_until(&mut svc, Duration::from_secs(5), |o| {
        o.events.iter().any(|e| e.state == RepoCloneState::Done as i32)
    });
    let done2 = out2
        .events
        .iter()
        .find(|e| e.state == RepoCloneState::Done as i32)
        .expect("done event after timeout");
    assert!(done2.workspace_id.is_empty());
}

#[cfg(unix)]
struct ProgressCollectResult {
    saw_started: bool,
    progress_times: Vec<(Instant, Option<u32>)>,
    ws_req: Option<super::SyncRepoCloneWorkspaceRequest>,
}

#[cfg(unix)]
fn collect_progress_and_ws_request(svc: &mut RepoCloneNodeService, timeout: Duration) -> ProgressCollectResult {
    let mut progress_times = Vec::new();
    let mut saw_started = false;
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let now = Instant::now();
        let out = svc.poll(now);
        for ev in out.events {
            if ev.state == RepoCloneState::Started as i32 {
                saw_started = true;
            } else if ev.state == RepoCloneState::Progress as i32 {
                progress_times.push((now, ev.percent));
            }
        }
        if let Some(req) = out.workspace_requests.into_iter().next() {
            return ProgressCollectResult {
                saw_started,
                progress_times,
                ws_req: Some(req),
            };
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    ProgressCollectResult {
        saw_started,
        progress_times,
        ws_req: None,
    }
}

#[cfg(unix)]
#[test]
fn sync_repo_clone_busy_limits_cancel_and_stop_cleanup() {
    use crate::process::is_alive;

    let dir = TempDir::new().expect("tempdir");
    let pid_file = dir.path().join("clone.pid");
    let slow_git = write_executable_script(
        dir.path(),
        "fake-git-slow",
        &format!("#!/bin/sh\nsleep 30 &\necho $! >> \"{}\"\nwait\n", pid_file.display()),
    );

    let mut svc = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(dir.path().to_path_buf()),
        git_program: Some(slow_git),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });

    let dest1 = dir.path().join("repo-1");
    let dest2 = dir.path().join("repo-2");
    let dest3 = dir.path().join("repo-3");

    assert!(
        svc.handle_start(
            start_req(10, "acme/repo-1", &dest1.to_string_lossy(), "R1", 0),
            Instant::now()
        )
        .is_none()
    );

    // Same destination is refused with BUSY even when total active < 2.
    let same_dest = svc
        .handle_start(
            start_req(11, "acme/repo-1", &format!("{}/", dest1.display()), "R1 dup", 0),
            Instant::now(),
        )
        .expect("same destination busy");
    assert_eq!(same_dest.state, RepoCloneState::Refused as i32);
    assert_eq!(same_dest.refusal, RepoCloneRefusal::Busy as i32);

    // Second clone to a different destination is accepted.
    assert!(
        svc.handle_start(
            start_req(12, "acme/repo-2", &dest2.to_string_lossy(), "R2", 0),
            Instant::now()
        )
        .is_none()
    );

    // Third concurrent clone is refused with BUSY (max 2 per home).
    let third = svc
        .handle_start(
            start_req(13, "acme/repo-3", &dest3.to_string_lossy(), "R3", 0),
            Instant::now(),
        )
        .expect("two clones busy");
    assert_eq!(third.state, RepoCloneState::Refused as i32);
    assert_eq!(third.refusal, RepoCloneRefusal::Busy as i32);

    // Wait for both clones to start.
    let started = poll_until(&mut svc, Duration::from_secs(3), |o| {
        o.events
            .iter()
            .filter(|e| e.state == RepoCloneState::Started as i32)
            .count()
            == 2
    });
    assert_eq!(
        started
            .events
            .iter()
            .filter(|e| e.state == RepoCloneState::Started as i32)
            .count(),
        2
    );

    // Cancel clone 10 -> kills process group, cleans up dest1, emits CANCELLED.
    assert!(
        svc.handle_cancel(&RepoCloneCancel {
            node_id: "home-1".into(),
            request_id: 10,
        })
        .is_none(),
        "running clone must emit CANCELLED only after cleanup"
    );
    let cancelled = poll_until(&mut svc, Duration::from_secs(3), |o| {
        o.events
            .iter()
            .any(|e| e.request_id == 10 && e.state == RepoCloneState::Cancelled as i32)
    });
    assert!(
        cancelled
            .events
            .iter()
            .any(|e| e.request_id == 10 && e.state == RepoCloneState::Cancelled as i32)
    );
    assert!(!dest1.exists(), "cancelled clone must remove folder it created");

    // Home stop cancels remaining clone 12 with bounded wait and cleans up dest2.
    assert!(svc.cancel_all_and_wait(Duration::from_secs(3)));
    assert!(!dest2.exists(), "stop must remove partial folder created by clone");
    if let Ok(pids) = fs::read_to_string(&pid_file) {
        for line in pids.lines() {
            if let Ok(pid) = line.trim().parse::<u32>() {
                assert!(!is_alive(pid), "child pid {pid} must be dead after cancel/stop");
            }
        }
    }
}

#[test]
fn sync_repo_clone_real_hub_and_publisher_connect_and_away_sees_online_home() {
    let dir = TempDir::new().expect("tempdir");
    let mut hub_cfg = horizon_hub::HubConfig::new("127.0.0.1:0".parse().expect("addr"), dir.path().join("hub.sqlite"));
    hub_cfg.flush_interval = Duration::from_millis(20);
    let hub = horizon_hub::start_hub(&hub_cfg).expect("start hub");
    let now = u64::try_from(crate::current_unix_millis()).unwrap_or(0);
    let (node_tok, away_tok) = hub.with_store(|s| {
        (
            s.issue_device("home-dev", "Home", DeviceRole::Full, "home-1", now)
                .expect("node token")
                .bearer_token,
            s.issue_device("away-dev", "Away", DeviceRole::Full, "", now)
                .expect("away token")
                .bearer_token,
        )
    });
    let ws_url = format!("ws://{}/sync", hub.local_addr());

    let mut pub_cfg = crate::sync::SyncPublisherConfig::new(&ws_url, &node_tok, "home-dev", "home-1", "Home");
    pub_cfg.poll_interval = Duration::from_millis(20);
    pub_cfg.folder_list_home_dir = Some(dir.path().to_path_buf());
    let mut publisher = crate::sync::SyncPublisher::start(pub_cfg).expect("start publisher");

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !publisher.is_online() {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(publisher.is_online(), "publisher failed to connect to real hub");

    // Connect raw away WebSocket client and verify the home node is online in BoardSummary.
    let mut req = ws_url.as_str().into_client_request().expect("ws req");
    req.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {}", away_tok.as_str())).expect("auth header"),
    );
    let (mut ws, _) = tungstenite::connect(req).expect("away connect");
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "away-dev".into(),
        display_name: "Away".into(),
        role: DeviceRole::Full as i32,
        capabilities: vec![CAPABILITY_REPO_CLONE_V1.into()],
        ..Hello::default()
    };
    let bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::Hello(hello)),
    })
    .expect("encode hello");
    ws.send(tungstenite::Message::Binary(bytes.into())).expect("send hello");

    let mut saw_home_online = false;
    for _ in 0..8 {
        let Ok(tungstenite::Message::Binary(frame)) = ws.read() else {
            break;
        };
        let env = decode_and_sanitize_envelope(&frame).expect("decode envelope");
        if let Some(EnvelopePayload::BoardSummary(summary)) = env.payload
            && summary.nodes.iter().any(|n| n.node_id == "home-1" && n.online)
        {
            saw_home_online = true;
            break;
        }
    }
    assert!(
        saw_home_online,
        "home publisher with repo-clone-v1 must appear online through the real hub"
    );

    let _ = ws.close(None);
    assert!(publisher.shutdown(Duration::from_secs(2)));
    drop(hub);
}

#[cfg(unix)]
#[test]
fn sync_repo_clone_failed_events_map_errors_and_sanitize_other_detail() {
    let dir = TempDir::new().expect("tempdir");

    // Auth failure -> AuthRequired with empty error_detail and folder cleaned up.
    let auth_git = write_executable_script(
        dir.path(),
        "fake-git-auth",
        "#!/bin/sh\necho 'fatal: Authentication failed for repo' >&2\nexit 128\n",
    );
    let mut svc_auth = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(dir.path().to_path_buf()),
        git_program: Some(auth_git),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });
    let dest_auth = dir.path().join("auth-fail");
    assert!(
        svc_auth
            .handle_start(
                start_req(20, "acme/private", &dest_auth.to_string_lossy(), "Priv", 0),
                Instant::now()
            )
            .is_none()
    );
    let out_auth = poll_until(&mut svc_auth, Duration::from_secs(3), |o| {
        o.events.iter().any(|e| e.state == RepoCloneState::Failed as i32)
    });
    let ev_auth = out_auth
        .events
        .iter()
        .find(|e| e.state == RepoCloneState::Failed as i32)
        .expect("auth failed event");
    assert_eq!(ev_auth.error, RepoCloneErrorKind::AuthRequired as i32);
    assert!(ev_auth.error_detail.is_empty());
    assert!(!dest_auth.exists(), "failed clone must remove folder it created");

    // Hostile Other failure -> Other with single-line sanitized error_detail <= 200 chars.
    let other_git = write_executable_script(
        dir.path(),
        "fake-git-other",
        "#!/bin/sh\nprintf 'fatal: bad https://alice:topsecret@github.com/acme/web.git\\nsecond line\\n' >&2\nexit 128\n",
    );
    let mut svc_other = RepoCloneNodeService::new(RepoCloneNodeConfig {
        home_dir: Some(dir.path().to_path_buf()),
        git_program: Some(other_git),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });
    let dest_other = dir.path().join("other-fail");
    assert!(
        svc_other
            .handle_start(
                start_req(21, "acme/web", &dest_other.to_string_lossy(), "Web", 0),
                Instant::now()
            )
            .is_none()
    );
    let out_other = poll_until(&mut svc_other, Duration::from_secs(3), |o| {
        o.events.iter().any(|e| e.state == RepoCloneState::Failed as i32)
    });
    let ev_other = out_other
        .events
        .iter()
        .find(|e| e.state == RepoCloneState::Failed as i32)
        .expect("other failed event");
    assert_eq!(ev_other.error, RepoCloneErrorKind::Other as i32);
    assert!(!ev_other.error_detail.is_empty());
    assert!(!ev_other.error_detail.contains("topsecret"));
    assert!(!ev_other.error_detail.contains('\n'));
    assert!(ev_other.error_detail.chars().count() <= MAX_REPO_CLONE_ERROR_DETAIL_CHARS);
}

#[cfg(unix)]
fn run_mock_repo_clone_hub(
    listener: &std::net::TcpListener,
    dest_for_hub: &str,
) -> (bool, bool, Option<RepoCloneEvent>) {
    use horizon_sync_protocol::Welcome;

    let (stream, _) = listener.accept().expect("accept publisher");
    let mut ws = tungstenite::accept(stream).expect("ws accept");
    let tungstenite::Message::Binary(hello_frame) = ws.read().expect("read hello") else {
        panic!("expected binary hello");
    };
    let hello_env = decode_and_sanitize_envelope(&hello_frame).expect("decode hello");
    let Some(EnvelopePayload::Hello(hello)) = hello_env.payload else {
        panic!("expected Hello");
    };
    assert!(hello.capabilities.iter().any(|c| c == CAPABILITY_REPO_CLONE_V1));

    let welcome = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::Welcome(Welcome {
            protocol_version: PROTOCOL_VERSION,
            store_id: "test-store".into(),
            role: DeviceRole::Full as i32,
            capabilities: vec![CAPABILITY_REPO_CLONE_V1.into()],
            ..Welcome::default()
        })),
    })
    .expect("encode welcome");
    ws.send(tungstenite::Message::Binary(welcome.into()))
        .expect("send welcome");

    let encode_request = |payload| {
        tungstenite::Message::Binary(
            encode_envelope(&SyncEnvelope { payload: Some(payload) })
                .expect("encode")
                .into(),
        )
    };
    let probe = probe_req(101, "acme/parking-web", "");
    ws.send(encode_request(EnvelopePayload::RepoCloneProbeRequest(probe)))
        .expect("send probe");

    let (mut saw_probe_ok, mut saw_started, mut done_event) = (false, false, None);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && done_event.is_none() {
        let Ok(tungstenite::Message::Binary(frame)) = ws.read() else {
            break;
        };
        let env = decode_and_sanitize_envelope(&frame).expect("decode env");
        match env.payload {
            Some(EnvelopePayload::RepoCloneProbeReply(reply)) if reply.request_id == 101 => {
                assert_eq!(reply.outcome, RepoCloneProbeOutcome::Ok as i32);
                assert_eq!(reply.destination, dest_for_hub);
                assert_eq!(reply.destination_state, RepoCloneDestinationState::Free as i32);
                saw_probe_ok = true;
                // The home answers each request on its own thread, so the start waits for the
                // probe reply, as in the clone dialog. Otherwise the probe can see the new folder.
                let start = start_req(102, "acme/parking-web", dest_for_hub, "Parking Web", 3);
                ws.send(encode_request(EnvelopePayload::RepoCloneStart(start)))
                    .expect("send start");
            }
            Some(EnvelopePayload::RepoCloneEvent(ev)) if ev.request_id == 102 => {
                if ev.state == RepoCloneState::Started as i32 {
                    saw_started = true;
                } else if ev.state == RepoCloneState::Done as i32 {
                    done_event = Some(ev);
                }
            }
            _ => {}
        }
    }
    (saw_probe_ok, saw_started, done_event)
}

#[cfg(unix)]
#[test]
fn sync_repo_clone_publisher_wire_roundtrip_probe_start_and_done() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    fs::create_dir_all(home.join("github")).expect("github root");
    let fake_git = write_executable_script(dir.path(), "fake-git-ok", "#!/bin/sh\nexit 0\n");
    let dest = home.join("github/parking-web");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock hub");
    let addr = listener.local_addr().expect("local addr");
    let dest_for_hub = dest.to_string_lossy().into_owned();
    let hub_thread = std::thread::spawn(move || run_mock_repo_clone_hub(&listener, &dest_for_hub));

    let ws_url = format!("ws://{addr}/sync");
    let mut pub_cfg = crate::sync::SyncPublisherConfig::new(
        &ws_url,
        "tok-0123456789abcdef0123456789abcdef",
        "home-dev",
        "home-1",
        "Home",
    );
    pub_cfg.poll_interval = Duration::from_millis(15);
    pub_cfg.repo_clone_node = Some(RepoCloneNodeConfig {
        home_dir: Some(home),
        git_program: Some(fake_git),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });
    let mut publisher = crate::sync::SyncPublisher::start(pub_cfg).expect("start publisher");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut handled_ws = false;
    while Instant::now() < deadline && !handled_ws {
        for ws_req in publisher.take_repo_clone_workspace_requests() {
            assert_eq!(ws_req.request_id, 102);
            assert_eq!(ws_req.workspace_name, "Parking Web");
            assert_eq!(ws_req.color_idx, 3);
            assert_eq!(ws_req.cwd, dest.to_string_lossy());
            publisher.complete_repo_clone_workspace(ws_req.request_id, Some("ws-cloned-1"));
            handled_ws = true;
        }
        if !handled_ws {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert!(handled_ws, "publisher must queue workspace creation on clone Done");

    let (saw_probe_ok, saw_started, done_event) = hub_thread.join().expect("hub thread");
    assert!(saw_probe_ok, "expected RepoCloneProbeReply Ok");
    assert!(saw_started, "expected RepoCloneEvent Started");
    let done = done_event.expect("expected RepoCloneEvent Done");
    assert_eq!(done.workspace_id, "ws-cloned-1");
    assert_eq!(done.destination, dest.to_string_lossy());

    assert!(publisher.shutdown(Duration::from_secs(2)));
}
