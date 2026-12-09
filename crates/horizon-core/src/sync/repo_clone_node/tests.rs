use std::fs;
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_REPO_CLONE_V1, DeviceRole, EnvelopePayload, MAX_REPO_SEARCH_RESULTS, PROTOCOL_VERSION, RepoCloneCancel,
    RepoCloneDestinationState, RepoCloneProbeOutcome, RepoCloneProbeRequest, RepoCloneRefusal, RepoCloneStart,
    RepoCloneState, RepoSearchRequest, RepoSearchStatus, SyncEnvelope, Welcome, decode_and_sanitize_envelope,
    encode_envelope,
};
use tempfile::TempDir;

use super::mapping::{map_destination_state, map_gh_error, map_gh_status};
use super::{RepoCloneNodeConfig, RepoCloneNodeService, RepoClonePollOutput};
use crate::repo_clone::{CloneSource, CloneTransport, DestinationError, DestinationState, GhError, GhStatus};
use crate::sync::capabilities::node_hello_capabilities;
use crate::sync::device_video::VideoCapabilities;

#[cfg(unix)]
fn write_executable_script(dir: &Path, name: &str, body: &str) -> PathBuf {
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

fn probe_req(id: u64, source: &str, destination: &str) -> RepoCloneProbeRequest {
    RepoCloneProbeRequest {
        node_id: "home-1".into(),
        request_id: id,
        source: source.into(),
        destination: destination.into(),
    }
}

fn poll_until<F>(svc: &mut RepoCloneNodeService, timeout: Duration, mut pred: F) -> RepoClonePollOutput
where
    F: FnMut(&RepoClonePollOutput) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut combined = RepoClonePollOutput::default();
    while Instant::now() < deadline {
        let step = svc.poll(Instant::now());
        combined.probe_replies.extend(step.probe_replies);
        if pred(&combined) {
            return combined;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    combined
}

#[test]
fn sync_repo_clone_capability_not_declared_until_clone_execution_lands() {
    let caps = node_hello_capabilities(VideoCapabilities::default(), true);
    assert!(
        !caps.iter().any(|c| c == CAPABILITY_REPO_CLONE_V1),
        "home must not declare repo-clone-v1 before clone execution is implemented"
    );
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
            home.join("no/such/deep/parent/repo").to_string_lossy().into_owned(),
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

fn run_mock_search_probe_hub(listener: &std::net::TcpListener, dest_for_hub: &str) -> (bool, bool, bool) {
    let (stream, _) = listener.accept().expect("accept publisher");
    let mut ws = tungstenite::accept(stream).expect("ws accept");
    let tungstenite::Message::Binary(hello_frame) = ws.read().expect("read hello") else {
        panic!("expected binary hello");
    };
    let hello_env = decode_and_sanitize_envelope(&hello_frame).expect("decode hello");
    let Some(EnvelopePayload::Hello(hello)) = hello_env.payload else {
        panic!("expected Hello");
    };
    assert!(
        !hello.capabilities.iter().any(|c| c == CAPABILITY_REPO_CLONE_V1),
        "part 1 home must not advertise repo-clone-v1"
    );

    let welcome = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::Welcome(Welcome {
            protocol_version: PROTOCOL_VERSION,
            store_id: "test-store".into(),
            role: DeviceRole::Full as i32,
            ..Welcome::default()
        })),
    })
    .expect("encode welcome");
    ws.send(tungstenite::Message::Binary(welcome.into()))
        .expect("send welcome");

    for payload in [
        EnvelopePayload::RepoSearchRequest(search_req(100, "")),
        EnvelopePayload::RepoCloneProbeRequest(probe_req(101, "acme/parking-web", "")),
        EnvelopePayload::RepoCloneStart(RepoCloneStart {
            node_id: "home-1".into(),
            request_id: 102,
            source: "acme/parking-web".into(),
            destination: dest_for_hub.to_owned(),
            workspace_name: "Parking Web".into(),
            color_idx: 3,
        }),
        EnvelopePayload::RepoCloneCancel(RepoCloneCancel {
            node_id: "home-1".into(),
            request_id: 102,
        }),
    ] {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
        ws.send(tungstenite::Message::Binary(bytes.into())).expect("send");
    }

    let (mut saw_search, mut saw_probe_ok, mut saw_start_unavailable) = (false, false, false);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !(saw_search && saw_probe_ok && saw_start_unavailable) {
        let Ok(tungstenite::Message::Binary(frame)) = ws.read() else {
            break;
        };
        let env = decode_and_sanitize_envelope(&frame).expect("decode env");
        match env.payload {
            Some(EnvelopePayload::RepoSearchReply(reply)) if reply.request_id == 100 => {
                assert_eq!(reply.status, RepoSearchStatus::Loading as i32);
                saw_search = true;
            }
            Some(EnvelopePayload::RepoCloneProbeReply(reply)) if reply.request_id == 101 => {
                assert_eq!(reply.outcome, RepoCloneProbeOutcome::Ok as i32);
                assert_eq!(reply.destination, dest_for_hub);
                assert_eq!(reply.destination_state, RepoCloneDestinationState::Free as i32);
                saw_probe_ok = true;
            }
            Some(EnvelopePayload::RepoCloneEvent(ev)) if ev.request_id == 102 => {
                assert_eq!(ev.state, RepoCloneState::Refused as i32);
                assert_eq!(ev.refusal, RepoCloneRefusal::Unavailable as i32);
                assert_eq!(ev.destination_state, RepoCloneDestinationState::Unspecified as i32);
                saw_start_unavailable = true;
            }
            _ => {}
        }
    }
    (saw_search, saw_probe_ok, saw_start_unavailable)
}

#[test]
fn sync_repo_clone_publisher_wire_roundtrip_search_probe_and_start_unavailable() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    fs::create_dir_all(home.join("github")).expect("github root");
    let dest = home.join("github/parking-web");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock hub");
    let addr = listener.local_addr().expect("local addr");
    let dest_for_hub = dest.to_string_lossy().into_owned();
    let hub_thread = std::thread::spawn(move || run_mock_search_probe_hub(&listener, &dest_for_hub));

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
        gh_program: Some(dir.path().join("no-such-gh")),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });
    let mut publisher = crate::sync::SyncPublisher::start(pub_cfg).expect("start publisher");

    let (saw_search, saw_probe_ok, saw_start_unavailable) = hub_thread.join().expect("hub thread");
    assert!(saw_search, "expected RepoSearchReply Loading");
    assert!(saw_probe_ok, "expected RepoCloneProbeReply Ok");
    assert!(saw_start_unavailable, "expected RepoCloneEvent Refused Unavailable");

    assert!(publisher.shutdown(Duration::from_secs(2)));
}
