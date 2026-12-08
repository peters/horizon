#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::process::is_alive;
use crate::repo_clone::{CloneSource, CloneTransport, CloneUrl, GhClient, GhError, GhRepo, GhStatus, match_repos};

use super::write_executable_script;

#[test]
fn probe_status_distinguishes_missing_ready_not_signed_in_and_unknown() {
    let dir = tempfile::tempdir().expect("tempdir");

    let missing = GhClient::with_program(dir.path().join("no-such-gh"));
    assert_eq!(missing.probe_status(), GhStatus::NotInstalled);

    let ready_script = write_executable_script(dir.path(), "gh-ready", "#!/bin/sh\nexit 0\n");
    assert_eq!(GhClient::with_program(ready_script).probe_status(), GhStatus::Ready);

    let signed_out_script = write_executable_script(
        dir.path(),
        "gh-signed-out",
        "#!/bin/sh\necho 'You are not logged into any GitHub hosts. Run gh auth login.' >&2\nexit 1\n",
    );
    assert_eq!(
        GhClient::with_program(signed_out_script).probe_status(),
        GhStatus::NotSignedIn
    );

    let offline_script = write_executable_script(
        dir.path(),
        "gh-offline",
        "#!/bin/sh\necho 'error connecting to api.github.com: dial tcp: no such host' >&2\nexit 1\n",
    );
    match GhClient::with_program(offline_script).probe_status() {
        GhStatus::Unknown(reason) => assert!(reason.contains("api.github.com"), "got: {reason}"),
        other => panic!("expected Unknown on network failure, got {other:?}"),
    }
}

#[test]
fn repo_list_fetches_three_pages_rebuilds_urls_and_drops_hostile_rows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let args_log = dir.path().join("args.log");
    let script = write_executable_script(
        dir.path(),
        "gh-three-pages",
        &format!(
            r#"#!/bin/sh
if [ "$1" = "config" ] && [ "$2" = "get" ] && [ "$3" = "git_protocol" ]; then
  printf 'ssh\n'
  exit 0
fi
printf '%s\n' "$*" >> "{}"
case "$*" in
  *"-f page=1"*)
    cat <<'EOF'
[
  {{"full_name":"--upload-pack=evil","description":"bad","private":false,"pushed_at":"2026-06-03T00:00:00Z","size":1,"archived":false,"fork":false}},
  {{"full_name":"acme/parking-web","description":"Parking\u001b[31m\napp\tfor\u0007demo","private":true,"pushed_at":"2026-06-03T12:00:00Z","updated_at":"2026-06-03T12:05:00Z","size":420,"archived":false,"fork":false}}
]
EOF
    ;;
  *"-f page=2"*)
    cat <<'EOF'
[
  {{"full_name":"../escape","description":"bad","private":false,"pushed_at":"2026-06-02T00:00:00Z","size":1,"archived":false,"fork":false}},
  {{"full_name":"org-one/billing-api","description":"Billing service","private":true,"pushed_at":"2026-06-02T10:00:00Z","size":80,"archived":true,"fork":false}}
]
EOF
    ;;
  *"-f page=3"*)
    cat <<'EOF'
[
  {{"full_name":"acme/bad\u001bname","description":"bad","private":false,"pushed_at":"2026-06-01T00:00:00Z","size":1,"archived":false,"fork":false}},
  {{"full_name":"acme/ops-fork","description":"Ops scripts","private":false,"pushed_at":"2026-06-01T09:00:00Z","size":15,"archived":false,"fork":true}}
]
EOF
    ;;
  *)
    echo "unexpected page request: $*" >&2
    exit 1
    ;;
esac
"#,
            args_log.display()
        ),
    );

    let client = GhClient::with_program(script).with_page_size(2);
    let repos = client
        .spawn_list()
        .recv_timeout(Duration::from_secs(5))
        .expect("recv")
        .expect("list result");

    assert_eq!(repos.len(), 3);
    assert_eq!(repos[0].source.owner_repo(), "acme/parking-web");
    assert_eq!(
        repos[0].source.url,
        CloneUrl::Ssh("git@github.com:acme/parking-web.git".to_owned())
    );
    assert_eq!(repos[0].description.as_deref(), Some("Parking app fordemo"));
    assert!(repos[0].is_private);
    assert_eq!(repos[0].pushed_at.as_deref(), Some("2026-06-03T12:00:00Z"));
    assert_eq!(repos[0].size_kb, Some(420));
    assert!(!repos[0].archived);
    assert!(!repos[0].fork);

    assert_eq!(repos[1].source.owner_repo(), "org-one/billing-api");
    assert!(repos[1].archived);
    assert_eq!(repos[2].source.owner_repo(), "acme/ops-fork");
    assert!(repos[2].fork);

    let logged = fs::read_to_string(&args_log).expect("read logged args");
    let lines: Vec<&str> = logged.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[0].contains("api --method GET user/repos"));
    assert!(lines[0].contains("-f sort=pushed"));
    assert!(lines[0].contains("-f affiliation=owner,collaborator,organization_member"));
    assert!(lines[0].contains("-f page=1"));
    assert!(lines[1].contains("-f page=2"));
    assert!(lines[2].contains("-f page=3"));
}

#[test]
fn repo_list_keeps_no_more_rows_than_the_cap() {
    let dir = tempfile::tempdir().expect("tempdir");
    let args_log = dir.path().join("args.log");
    let script = write_executable_script(
        dir.path(),
        "gh-many-rows",
        &format!(
            r#"#!/bin/sh
if [ "$1" = "config" ]; then
  printf 'https\n'
  exit 0
fi
printf '%s\n' "$*" >> "{}"
case "$*" in
  *"-f page=1"*)
    echo '[{{"full_name":"acme/one"}},{{"full_name":"acme/two"}}]'
    ;;
  *"-f page=2"*)
    echo '[{{"full_name":"acme/three"}},{{"full_name":"acme/four"}}]'
    ;;
  *)
    echo '[{{"full_name":"acme/five"}},{{"full_name":"acme/six"}}]'
    ;;
esac
"#,
            args_log.display()
        ),
    );

    let client = GhClient::with_program(script).with_page_size(2).with_max_repos(3);
    let repos = client
        .spawn_list()
        .recv_timeout(Duration::from_secs(5))
        .expect("recv")
        .expect("list result");

    let names: Vec<String> = repos.iter().map(|repo| repo.source.owner_repo()).collect();
    assert_eq!(names, ["acme/one", "acme/two", "acme/three"]);
    let pages = fs::read_to_string(&args_log).expect("args log");
    assert_eq!(pages.lines().count(), 2, "no page is asked for after the cap: {pages}");
}

#[test]
fn error_text_hides_credentials_after_a_line_break_or_a_tab() {
    use crate::repo_clone::child::sanitize_untrusted_text;

    let text = "fatal: https://github.com\nhttps://user:token@github.com/acme/app\thttps://other:secret@example.org";
    let clean = sanitize_untrusted_text(text, 400);
    assert!(!clean.contains("token"), "got: {clean}");
    assert!(!clean.contains("secret"), "got: {clean}");
    assert!(clean.contains("https://***@github.com/acme/app"), "got: {clean}");
    assert!(clean.contains("https://***@example.org"), "got: {clean}");
    assert!(clean.contains("fatal: https://github.com "), "got: {clean}");
}

#[test]
fn repo_list_stops_early_on_short_page() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pages_log = dir.path().join("pages.log");
    let script = write_executable_script(
        dir.path(),
        "gh-short-page",
        &format!(
            r#"#!/bin/sh
if [ "$1" = "config" ]; then
  exit 1
fi
printf '%s\n' "$*" >> "{}"
case "$*" in
  *"-f page=1"*)
    printf '[{{"full_name":"acme/a","private":false}},{{"full_name":"acme/b","private":false}}]'
    ;;
  *"-f page=2"*)
    printf '[{{"full_name":"acme/c","private":false}}]'
    ;;
  *)
    echo "page 3 must not be requested after short page 2" >&2
    exit 1
    ;;
esac
"#,
            pages_log.display()
        ),
    );

    let client = GhClient::with_program(script).with_page_size(2);
    let repos = client
        .spawn_list()
        .recv_timeout(Duration::from_secs(5))
        .expect("recv")
        .expect("list result");

    assert_eq!(repos.len(), 3);
    assert_eq!(
        repos[0].source.url,
        CloneUrl::Https("https://github.com/acme/a.git".to_owned())
    );
    let logged = fs::read_to_string(&pages_log).expect("read pages log");
    assert_eq!(logged.lines().count(), 2);
}

#[test]
fn slow_page_timeout_kills_child_process_group() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pid_file = dir.path().join("child.pid");
    let script = write_executable_script(
        dir.path(),
        "gh-slow-page2",
        &format!(
            r#"#!/bin/sh
if [ "$1" = "config" ]; then
  exit 1
fi
case "$*" in
  *"-f page=1"*)
    printf '[{{"full_name":"acme/a","private":false}},{{"full_name":"acme/b","private":false}}]'
    ;;
  *)
    sleep 30 &
    echo $! > "{}"
    wait
    ;;
esac
"#,
            pid_file.display()
        ),
    );

    let client = GhClient::with_program(script)
        .with_page_size(2)
        .with_timeout(Duration::from_millis(250));
    let result = client.spawn_list().recv_timeout(Duration::from_secs(5)).expect("recv");
    assert_eq!(result, Err(GhError::TimedOut));

    wait_for_pid_file_dead(&pid_file);
}

#[test]
fn dropping_repo_list_cancels_and_kills_child_process_group() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pid_file = dir.path().join("drop-child.pid");
    let script = write_executable_script(
        dir.path(),
        "gh-drop",
        &format!("#!/bin/sh\nsleep 30 &\necho $! > \"{}\"\nwait\n", pid_file.display()),
    );

    let client = GhClient::with_program(script).with_timeout(Duration::from_secs(15));
    let list = client.spawn_list();
    wait_for_file(&pid_file, Duration::from_secs(2));
    drop(list);

    wait_for_pid_file_dead(&pid_file);
}

#[test]
fn huge_output_and_bad_json_are_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");

    let huge = write_executable_script(
        dir.path(),
        "gh-huge",
        "#!/bin/sh\ndd if=/dev/zero bs=1024 count=64 2>/dev/null | tr '\\0' 'a'\n",
    );
    let client_huge = GhClient::with_program(huge).with_max_output_bytes(4096);
    let err = client_huge
        .spawn_list()
        .recv_timeout(Duration::from_secs(5))
        .expect("recv")
        .expect_err("huge output must fail");
    assert_eq!(err, GhError::OutputTooLarge);

    let bad_json = write_executable_script(
        dir.path(),
        "gh-bad-json",
        "#!/bin/sh\nif [ \"$1\" = \"config\" ]; then exit 1; fi\nprintf '{not json'\n",
    );
    let client_bad = GhClient::with_program(bad_json);
    let err = client_bad
        .spawn_list()
        .recv_timeout(Duration::from_secs(5))
        .expect("recv")
        .expect_err("bad json must fail");
    assert_eq!(err, GhError::InvalidJson);
}

#[test]
fn match_repos_filters_words_case_insensitively_and_ranks_name_then_pushed() {
    let repos = vec![
        sample_repo(
            "acme",
            "ops-tools",
            Some("Parking helper scripts"),
            Some("2026-06-10T00:00:00Z"),
        ),
        sample_repo(
            "acme",
            "parking-api",
            Some("Backend service"),
            Some("2026-06-05T00:00:00Z"),
        ),
        sample_repo(
            "acme",
            "parking-web",
            Some("Frontend portal"),
            Some("2026-06-08T00:00:00Z"),
        ),
        sample_repo("parking-org", "billing", Some("Invoices"), Some("2026-06-12T00:00:00Z")),
        sample_repo("acme", "unrelated", Some("Other repo"), Some("2026-06-15T00:00:00Z")),
    ];

    // Single word: name matches come first (newest pushed first), then owner/description matches (newest pushed first).
    let single: Vec<String> = match_repos("PARKING", &repos)
        .into_iter()
        .map(|repo| repo.source.owner_repo())
        .collect();
    assert_eq!(
        single,
        vec![
            "acme/parking-web",
            "acme/parking-api",
            "parking-org/billing",
            "acme/ops-tools",
        ]
    );

    // Multi-word: every word must match across name, owner, or description.
    let multi: Vec<String> = match_repos("acme parking", &repos)
        .into_iter()
        .map(|repo| repo.source.owner_repo())
        .collect();
    assert_eq!(multi, vec!["acme/parking-web", "acme/parking-api", "acme/ops-tools"]);

    // Empty query returns all repositories ordered by most recently pushed.
    let all: Vec<String> = match_repos("   ", &repos)
        .into_iter()
        .map(|repo| repo.source.owner_repo())
        .collect();
    assert_eq!(
        all,
        vec![
            "acme/unrelated",
            "parking-org/billing",
            "acme/ops-tools",
            "acme/parking-web",
            "acme/parking-api",
        ]
    );
}

fn sample_repo(owner: &str, repo: &str, description: Option<&str>, pushed_at: Option<&str>) -> GhRepo {
    GhRepo {
        source: CloneSource::from_parts("github.com", owner, repo, CloneTransport::Https).expect("source"),
        description: description.map(ToOwned::to_owned),
        is_private: false,
        pushed_at: pushed_at.map(ToOwned::to_owned),
        updated_at: None,
        size_kb: Some(10),
        archived: false,
        fork: false,
    }
}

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

fn wait_for_pid_file_dead(pid_file: &PathBuf) {
    if let Ok(content) = fs::read_to_string(pid_file)
        && let Ok(pid) = content.trim().parse::<u32>()
    {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if !is_alive(pid) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!is_alive(pid), "background child pid {pid} survived process-group kill");
    }
}
