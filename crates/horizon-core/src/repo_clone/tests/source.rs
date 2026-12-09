use crate::repo_clone::{
    CloneSource, CloneTransport, CloneUrl, MAX_HOST_LEN, MAX_OWNER_LEN, MAX_REPO_LEN, MAX_SOURCE_INPUT_LEN,
    parse_clone_source, parse_clone_source_with_shorthand,
};

#[test]
fn parses_https_urls_and_rebuilds_canonical_url() {
    let source = parse_clone_source("https://GitHub.com/acme/parking-web").expect("https url");
    assert_eq!(source.host, "github.com");
    assert_eq!(source.owner, "acme");
    assert_eq!(source.repo, "parking-web");
    assert_eq!(
        source.url,
        CloneUrl::Https("https://github.com/acme/parking-web.git".to_owned())
    );

    let with_git = parse_clone_source("https://github.com/acme/parking-web.git").expect("https .git url");
    assert_eq!(with_git, source);

    let with_slash = parse_clone_source("https://git.example.org/acme/parking-web/").expect("trailing slash");
    assert_eq!(with_slash.host, "git.example.org");
    assert_eq!(
        with_slash.url,
        CloneUrl::Https("https://git.example.org/acme/parking-web.git".to_owned())
    );
}

#[test]
fn parses_ssh_uri_and_scp_forms() {
    let ssh_uri = parse_clone_source("ssh://git@github.com/acme/parking-web.git").expect("ssh uri");
    assert_eq!(ssh_uri.host, "github.com");
    assert_eq!(ssh_uri.owner, "acme");
    assert_eq!(ssh_uri.repo, "parking-web");
    assert_eq!(
        ssh_uri.url,
        CloneUrl::Ssh("git@github.com:acme/parking-web.git".to_owned())
    );

    let scp = parse_clone_source("git@github.com:acme/parking-web").expect("scp ssh");
    assert_eq!(scp, ssh_uri);

    let scp_git = parse_clone_source("git@git.example.org:acme/parking-web.git").expect("scp ssh .git");
    assert_eq!(scp_git.host, "git.example.org");
    assert_eq!(
        scp_git.url,
        CloneUrl::Ssh("git@git.example.org:acme/parking-web.git".to_owned())
    );
}

#[test]
fn parses_pasted_git_and_gh_clone_commands() {
    let git_https = parse_clone_source("git clone https://github.com/acme/parking-web.git").expect("git clone https");
    assert_eq!(git_https.owner_repo(), "acme/parking-web");
    assert_eq!(git_https.url.transport(), CloneTransport::Https);

    let git_ssh = parse_clone_source("git clone git@github.com:acme/parking-web.git").expect("git clone ssh");
    assert_eq!(git_ssh.url.transport(), CloneTransport::Ssh);

    let gh_short = parse_clone_source("gh repo clone acme/parking-web").expect("gh repo clone shorthand");
    assert_eq!(gh_short.host, "github.com");
    assert_eq!(gh_short.owner_repo(), "acme/parking-web");

    let gh_url = parse_clone_source("gh repo clone https://github.com/acme/parking-web").expect("gh repo clone url");
    assert_eq!(gh_url, gh_short);
}

#[test]
fn shorthand_requires_explicit_opt_in() {
    assert_eq!(parse_clone_source("acme/parking-web"), None);

    let parsed = parse_clone_source_with_shorthand("acme/parking-web", true).expect("shorthand allowed");
    assert_eq!(parsed.host, "github.com");
    assert_eq!(parsed.owner, "acme");
    assert_eq!(parsed.repo, "parking-web");
    assert_eq!(
        parsed.url,
        CloneUrl::Https("https://github.com/acme/parking-web.git".to_owned())
    );
}

#[test]
fn refuses_credentials_in_urls() {
    for input in [
        "https://user:pass@github.com/acme/parking-web.git",
        "https://token@github.com/acme/parking-web.git",
        "ssh://git:secret@github.com/acme/parking-web.git",
        "ssh://other@github.com/acme/parking-web.git",
        "git clone https://user:secret@github.com/acme/parking-web.git",
    ] {
        assert_eq!(parse_clone_source(input), None, "must refuse: {input}");
    }
}

#[test]
fn refuses_flags_and_extra_command_arguments() {
    for input in [
        "--upload-pack=evil",
        "-oProxyCommand=evil",
        "git clone --upload-pack=evil https://github.com/acme/parking-web",
        "git clone https://github.com/acme/parking-web extra",
        "gh repo clone --help",
        "gh repo clone acme/parking-web -- --upload-pack=evil",
        "acme/-parking-web",
        "-acme/parking-web",
    ] {
        assert_eq!(
            parse_clone_source_with_shorthand(input, true),
            None,
            "must refuse: {input}"
        );
    }
}

#[test]
fn refuses_disallowed_transports() {
    for input in [
        "ext::sh -c id",
        "file:///tmp/repo",
        "FILE:///tmp/repo",
        "fd::3",
        "http://github.com/acme/parking-web",
        "git://github.com/acme/parking-web.git",
        "ftp://github.com/acme/parking-web.git",
    ] {
        assert_eq!(
            parse_clone_source_with_shorthand(input, true),
            None,
            "must refuse: {input}"
        );
    }
}

#[test]
fn refuses_whitespace_control_chars_traversal_and_bad_segments() {
    let overlong_total = format!("https://github.com/acme/{}", "a".repeat(MAX_SOURCE_INPUT_LEN));
    let overlong_owner = format!("https://github.com/{}/repo", "a".repeat(MAX_OWNER_LEN + 1));
    let overlong_repo = format!("https://github.com/acme/{}", "a".repeat(MAX_REPO_LEN + 1));

    for input in [
        "",
        "   ",
        "https://github.com/acme/parking-web\n",
        "https://github.com/acme/parking-web\r",
        "https://github.com/acme/parking-web\t",
        "https://github.com/acme/parking-web\0",
        "https://github.com/acme/parking\x1b[31m-web",
        "https://github.com/acme/parking web",
        "https://github.com/acme/../parking-web",
        "https://github.com/../parking-web",
        "https://github.com/acme/..",
        "https://github.com/acme/.",
        "https://github.com//parking-web",
        "https://github.com/acme/",
        "https://github.com/acme/parking-web/extra",
        "https://github.com/acme/parking-web?foo=bar",
        "https://github.com/acme/parking-web#main",
        "https://github.com/acme/parking$web",
        "https://localhost/acme/parking-web",
        "https://github.com:443/acme/parking-web",
        "git@github.com:/acme/parking-web",
        ".acme/parking-web",
        &overlong_total,
        &overlong_owner,
        &overlong_repo,
    ] {
        assert_eq!(
            parse_clone_source_with_shorthand(input, true),
            None,
            "must refuse: {input}"
        );
    }
}

#[test]
fn same_repository_ignores_case_and_transport() {
    let https = CloneSource::from_parts("GitHub.com", "Acme", "Parking-Web", CloneTransport::Https).expect("https");
    let ssh = https.with_transport(CloneTransport::Ssh);
    let other_case =
        CloneSource::from_parts("github.com", "acme", "parking-web", CloneTransport::Ssh).expect("other case");
    assert!(https.same_repository(&ssh));
    assert!(https.same_repository(&other_case));
    assert_eq!(ssh.url, CloneUrl::Ssh("git@github.com:Acme/Parking-Web.git".to_owned()));
}

#[test]
fn protocol_wire_bounds_cover_core_source_bounds() {
    const {
        assert!(horizon_sync_protocol::MAX_REPO_OWNER_LEN >= MAX_OWNER_LEN);
        assert!(horizon_sync_protocol::MAX_REPO_NAME_LEN >= MAX_REPO_LEN);
        assert!(horizon_sync_protocol::MAX_REPO_HOST_LEN >= MAX_HOST_LEN);
        assert!(horizon_sync_protocol::MAX_REPO_SOURCE_INPUT_BYTES >= MAX_SOURCE_INPUT_LEN);
    }

    let max_owner = "a".repeat(MAX_OWNER_LEN);
    let max_repo = "b".repeat(MAX_REPO_LEN);
    let source =
        CloneSource::from_parts("git.example.org", &max_owner, &max_repo, CloneTransport::Https).expect("max source");
    horizon_sync_protocol::validate_repo_host(&source.host, "host").expect("wire accepts core host");
    horizon_sync_protocol::validate_repo_name_with_owner(&source.owner_repo(), "name_with_owner")
        .expect("wire accepts core owner/repo");
}
