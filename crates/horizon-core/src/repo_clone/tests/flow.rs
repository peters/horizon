use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::dir_search::{Checkout, RemoteName, parse_remote_url};
use crate::repo_clone::flow::{
    CloneEffect, CloneStep, CloneStepEvent, ConfirmAction, DestinationCheckState, GitHubSectionStatus, MAX_GITHUB_ROWS,
    can_retry_clone_error, choose_clone_root, clone_error_line, clone_root_from_destination, confirm_action_label,
    default_clone_destination, destination_reason, github_section_rows, github_section_status, pasted_clone_row,
    progress_label, resolve_destination_input, same_clone_source, same_remote_repo, source_matches_remote, step_title,
    suggested_clone_root,
};
use crate::repo_clone::{
    CloneError, CloneEvent, ClonePhase, CloneProgress, CloneSource, CloneTransport, DestinationError, DestinationState,
    GhError, GhRepo, GhStatus, check_destination, parse_clone_source,
};

fn sample_source(host: &str, owner: &str, repo: &str, transport: CloneTransport) -> CloneSource {
    CloneSource::from_parts(host, owner, repo, transport).expect("valid sample source")
}

fn sample_gh_repo(owner: &str, repo: &str, description: Option<&str>, pushed_at: &str) -> GhRepo {
    GhRepo {
        source: sample_source("github.com", owner, repo, CloneTransport::Https),
        description: description.map(str::to_owned),
        is_private: false,
        pushed_at: Some(pushed_at.to_owned()),
        updated_at: None,
        size_kb: Some(42),
        archived: false,
        fork: false,
    }
}

fn sample_checkout(path: &str, remote_url: Option<&str>) -> Checkout {
    let path_buf = PathBuf::from(path);
    let name = path_buf
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    Checkout {
        path: path_buf,
        name,
        remote: remote_url.and_then(parse_remote_url),
        branch: Some("main".to_owned()),
    }
}

#[test]
fn remote_identity_helper_applies_host_github_case_and_git_suffix_rules() {
    // A name that is not ASCII and has no whole `.git` at its end stays as it is.
    assert!(same_remote_repo(
        "example.org",
        "acme",
        "aéé",
        "example.org",
        "acme",
        "aéé"
    ));
    assert!(!same_remote_repo(
        "example.org",
        "acme",
        "aéé",
        "example.org",
        "acme",
        "a"
    ));

    assert!(same_remote_repo(
        "GitHub.COM",
        "Acme",
        "Parking-Web.git",
        "github.com",
        "acme",
        "parking-web",
    ));
    assert!(same_remote_repo(
        "github.com",
        "acme",
        "parking-web.GIT",
        "github.com",
        "ACME",
        "PARKING-WEB",
    ));
    assert!(same_remote_repo(
        "Git.Example.Org",
        "Team",
        "App.git",
        "git.example.org",
        "Team",
        "App",
    ));
    assert!(
        !same_remote_repo("git.example.org", "Team", "App", "git.example.org", "team", "app",),
        "non-GitHub hosts compare owner/repo with exact case"
    );
    assert!(!same_remote_repo(
        "github.com",
        "acme",
        "app",
        "gitlab.example.com",
        "acme",
        "app",
    ));

    let clone_source = parse_clone_source("https://github.com/Acme/Parking-Web.git").expect("clone source");
    let local_remote = parse_remote_url("git@GitHub.COM:acme/parking-web.git").expect("local remote");
    assert!(source_matches_remote(&clone_source, &local_remote));

    let ssh_source = parse_clone_source("git@github.com:acme/parking-web.git").expect("ssh source");
    assert!(same_clone_source(&clone_source, &ssh_source));
}

#[test]
fn github_rows_dedup_local_checkouts_ignoring_github_case_and_git_suffix() {
    let mut private_fork = sample_gh_repo("acme", "billing-api", Some("Billing service"), "2026-03-02T00:00:00Z");
    private_fork.is_private = true;
    private_fork.archived = true;
    private_fork.fork = true;

    let repos = vec![
        sample_gh_repo("Acme", "Parking-Web", Some("Web portal"), "2026-03-05T00:00:00Z"),
        sample_gh_repo("acme", "mobile-app", Some("Mobile client"), "2026-03-04T00:00:00Z"),
        private_fork,
    ];
    let local_checkouts = vec![
        sample_checkout("/work/parking-web", Some("git@GitHub.COM:acme/parking-web.git")),
        sample_checkout(
            "/work/other-host",
            Some("https://gitlab.example.com/acme/mobile-app.git"),
        ),
    ];
    let recent_paths = vec![PathBuf::from("/work/parking-web")];

    let rows = github_section_rows("", &repos, &local_checkouts, &recent_paths);
    let names: Vec<&str> = rows.iter().map(|row| row.owner_repo.as_str()).collect();
    assert_eq!(names, vec!["acme/mobile-app", "acme/billing-api"]);

    assert_eq!(rows[0].description.as_deref(), Some("Mobile client"));
    assert!(!rows[0].is_private);
    assert!(!rows[0].archived);
    assert!(!rows[0].fork);

    assert_eq!(rows[1].description.as_deref(), Some("Billing service"));
    assert!(rows[1].is_private);
    assert!(rows[1].archived);
    assert!(rows[1].fork);
}

#[test]
fn github_rows_filter_with_match_repos_and_cap_at_eight() {
    let repos: Vec<GhRepo> = (0..12)
        .map(|idx| {
            sample_gh_repo(
                "acme",
                &format!("service-{idx:02}"),
                Some("Shared backend"),
                &format!("2026-03-{:02}T00:00:00Z", idx + 1),
            )
        })
        .collect();

    let rows = github_section_rows("service", &repos, &[], &[]);
    assert_eq!(rows.len(), MAX_GITHUB_ROWS);
    assert_eq!(rows[0].owner_repo, "acme/service-11");
    assert_eq!(rows[7].owner_repo, "acme/service-04");

    let narrowed = github_section_rows("service-03", &repos, &[], &[]);
    assert_eq!(narrowed.len(), 1);
    assert_eq!(narrowed[0].owner_repo, "acme/service-03");
}

#[test]
fn pasted_source_respects_shorthand_rule_and_returns_none_on_invalid_input() {
    for raw in [
        "https://github.com/acme/parking-web",
        "https://github.com/acme/parking-web.git",
        "git@github.com:acme/parking-web.git",
        "ssh://git@github.com/acme/parking-web.git",
        "git clone https://github.com/acme/parking-web.git",
        "gh repo clone acme/parking-web",
    ] {
        let row_with_local = pasted_clone_row(raw, true).expect("explicit URL works even with local match");
        assert_eq!(row_with_local.owner_repo, "acme/parking-web");
        assert_eq!(row_with_local.label, "Clone acme/parking-web");

        let row_without_local = pasted_clone_row(raw, false).expect("explicit URL works without local match");
        assert_eq!(row_without_local.label, "Clone acme/parking-web");
    }

    assert_eq!(
        pasted_clone_row("acme/parking-web", true),
        None,
        "shorthand is suppressed when a local checkout matched"
    );
    let shorthand =
        pasted_clone_row("acme/parking-web", false).expect("shorthand works when no local checkout matched");
    assert_eq!(shorthand.owner_repo, "acme/parking-web");
    assert_eq!(shorthand.label, "Clone acme/parking-web");

    for invalid in [
        "",
        "parking-web",
        "/tmp/acme/parking-web",
        "~/github/parking-web",
        "http://github.com/acme/parking-web",
        "https://user:secret@github.com/acme/parking-web",
        "-oProxyCommand=id",
        "ext::sh -c id",
    ] {
        assert_eq!(pasted_clone_row(invalid, false), None, "should reject {invalid}");
        assert_eq!(pasted_clone_row(invalid, true), None, "should reject {invalid}");
    }
}

#[test]
fn section_status_covers_all_states_and_pasted_url_works_in_every_state() {
    let not_installed = github_section_status(Some(&GhStatus::NotInstalled), None);
    assert_eq!(not_installed, GitHubSectionStatus::NotInstalled);
    assert!(!not_installed.is_ready());
    assert!(not_installed.line().expect("line").contains("gh"));

    let not_installed_err = github_section_status(None, Some(&Err(GhError::NotInstalled)));
    assert_eq!(not_installed_err, GitHubSectionStatus::NotInstalled);

    let not_signed_in = github_section_status(Some(&GhStatus::NotSignedIn), None);
    assert_eq!(not_signed_in, GitHubSectionStatus::NotSignedIn);
    assert!(not_signed_in.line().expect("line").contains("gh auth login"));

    let not_signed_in_err = github_section_status(None, Some(&Err(GhError::NotSignedIn)));
    assert_eq!(not_signed_in_err, GitHubSectionStatus::NotSignedIn);

    let loading_none = github_section_status(None, None);
    assert_eq!(loading_none, GitHubSectionStatus::Loading);
    assert!(loading_none.line().expect("line").contains("Loading"));

    let loading_ready_probe = github_section_status(Some(&GhStatus::Ready), None);
    assert_eq!(loading_ready_probe, GitHubSectionStatus::Loading);

    let failed_timed_out = github_section_status(Some(&GhStatus::Ready), Some(&Err(GhError::TimedOut)));
    assert!(matches!(failed_timed_out, GitHubSectionStatus::Failed(_)));
    assert!(failed_timed_out.line().expect("line").contains("timed out"));

    let failed_sanitized = github_section_status(
        Some(&GhStatus::Ready),
        Some(&Err(GhError::CommandFailed(
            "\x1b[31mhttps://user:secret@github.com/acme/web failed\x07".to_owned(),
        ))),
    );
    let line = failed_sanitized.line().expect("failed line");
    assert!(!line.contains('\x1b'));
    assert!(!line.contains('\x07'));
    assert!(!line.contains("secret"));
    assert!(line.contains("***@github.com"));

    let failed_unknown = github_section_status(Some(&GhStatus::Unknown("network unreachable".to_owned())), None);
    assert_eq!(
        failed_unknown,
        GitHubSectionStatus::Failed("network unreachable".to_owned())
    );

    let ready = github_section_status(Some(&GhStatus::Ready), Some(&Ok(Vec::new())));
    assert_eq!(ready, GitHubSectionStatus::Ready);
    assert!(ready.is_ready());
    assert_eq!(ready.line(), None);

    // A pasted Git URL works in every GitHub section status because `git` clones it.
    for status in [not_installed, not_signed_in, loading_none, failed_timed_out, ready] {
        let _ = status.line();
        let row = pasted_clone_row("https://github.com/acme/parking-web.git", false).expect("pasted URL row");
        assert_eq!(row.label, "Clone acme/parking-web");
    }
}

#[test]
fn state_machine_confirm_clone_progress_stall_and_done() {
    let source = sample_source("github.com", "acme", "parking-web", CloneTransport::Https);
    let initial_dest = PathBuf::from("/work/parking-web");
    let (mut step, effect) = CloneStep::start_confirm(source.clone(), initial_dest.clone());
    assert_eq!(effect, CloneEffect::CheckDestination(initial_dest.clone()));
    assert_eq!(step.confirm_action(), None);
    assert_eq!(step_title(&step), "Clone acme/parking-web");

    // Confirm while still checking does nothing.
    assert_eq!(step.handle(CloneStepEvent::Confirm), None);

    // Edit destination requests a new check.
    let edited_dest = PathBuf::from("/work/custom-dir");
    assert_eq!(
        step.handle(CloneStepEvent::EditDestination(edited_dest.clone())),
        Some(CloneEffect::CheckDestination(edited_dest.clone()))
    );

    // Stale check result for the previous path is ignored.
    assert_eq!(
        step.handle(CloneStepEvent::DestinationChecked {
            path: initial_dest,
            result: Ok(DestinationState::Free),
        }),
        None
    );
    assert_eq!(step.confirm_action(), None);

    // Current path check returns EmptyFolder -> ready to clone.
    assert_eq!(
        step.handle(CloneStepEvent::DestinationChecked {
            path: edited_dest.clone(),
            result: Ok(DestinationState::EmptyFolder),
        }),
        None
    );
    assert_eq!(step.confirm_action(), Some(ConfirmAction::Clone));
    assert_eq!(confirm_action_label(ConfirmAction::Clone), "Clone");

    // Confirm starts cloning.
    assert_eq!(
        step.handle(CloneStepEvent::Confirm),
        Some(CloneEffect::StartClone {
            source: source.clone(),
            destination: edited_dest.clone(),
        })
    );
    assert_eq!(step_title(&step), "Cloning acme/parking-web");

    // Progress and stall updates.
    let update = CloneProgress {
        phase: ClonePhase::ReceivingObjects,
        percent: Some(42),
    };
    assert_eq!(step.handle(CloneStepEvent::Clone(CloneEvent::Progress(update))), None);
    assert_eq!(
        step,
        CloneStep::Cloning {
            source: source.clone(),
            destination: edited_dest.clone(),
            progress: Some(update),
            stalled: false,
        }
    );

    assert_eq!(step.handle(CloneStepEvent::Clone(CloneEvent::Stalled)), None);
    assert_eq!(
        step,
        CloneStep::Cloning {
            source: source.clone(),
            destination: edited_dest.clone(),
            progress: Some(update),
            stalled: true,
        }
    );

    // New progress clears stalled flag.
    let update2 = CloneProgress {
        phase: ClonePhase::ResolvingDeltas,
        percent: Some(80),
    };
    assert_eq!(step.handle(CloneStepEvent::Clone(CloneEvent::Progress(update2))), None);
    assert_eq!(
        step,
        CloneStep::Cloning {
            source: source.clone(),
            destination: edited_dest.clone(),
            progress: Some(update2),
            stalled: false,
        }
    );

    // Done emits OpenWorkspace.
    assert_eq!(
        step.handle(CloneStepEvent::Clone(CloneEvent::Done(edited_dest.clone()))),
        Some(CloneEffect::OpenWorkspace(edited_dest.clone()))
    );
    assert_eq!(
        step,
        CloneStep::Done {
            source,
            path: edited_dest,
        }
    );
    assert_eq!(step_title(&step), "Cloned acme/parking-web");
}

#[test]
fn state_machine_existing_same_checkout_opens_and_blocks_occupied_or_different() {
    let source = sample_source("github.com", "acme", "parking-web", CloneTransport::Https);
    let dest = PathBuf::from("/work/parking-web");
    let (mut step, _) = CloneStep::start_confirm(source.clone(), dest.clone());

    // Occupied blocks confirm.
    step.handle(CloneStepEvent::DestinationChecked {
        path: dest.clone(),
        result: Ok(DestinationState::Occupied),
    });
    assert_eq!(step.confirm_action(), None);
    assert_eq!(step.handle(CloneStepEvent::Confirm), None);

    // Different checkout blocks confirm.
    let other_repo = sample_source("github.com", "acme", "other-repo", CloneTransport::Ssh);
    step.handle(CloneStepEvent::DestinationChecked {
        path: dest.clone(),
        result: Ok(DestinationState::ExistingCheckoutOf(other_repo)),
    });
    assert_eq!(step.confirm_action(), None);
    assert_eq!(step.handle(CloneStepEvent::Confirm), None);

    // Invalid destination blocks confirm.
    step.handle(CloneStepEvent::DestinationChecked {
        path: dest.clone(),
        result: Err(DestinationError::InsideGitDir),
    });
    assert_eq!(step.confirm_action(), None);
    assert_eq!(step.handle(CloneStepEvent::Confirm), None);

    // Existing checkout of the same repo (different case and SSH transport) offers Open existing folder.
    let same_repo = sample_source("github.com", "ACME", "Parking-Web", CloneTransport::Ssh);
    step.handle(CloneStepEvent::DestinationChecked {
        path: dest.clone(),
        result: Ok(DestinationState::ExistingCheckoutOf(same_repo)),
    });
    assert_eq!(step.confirm_action(), Some(ConfirmAction::OpenExisting));
    assert_eq!(
        confirm_action_label(ConfirmAction::OpenExisting),
        "Open existing folder"
    );

    assert_eq!(
        step.handle(CloneStepEvent::Confirm),
        Some(CloneEffect::OpenWorkspace(dest.clone()))
    );
    assert_eq!(step, CloneStep::Done { source, path: dest });
}

#[test]
fn state_machine_handles_failure_retry_back_to_confirm_and_cancel() {
    let source = sample_source("github.com", "acme", "parking-web", CloneTransport::Https);
    let dest = PathBuf::from("/work/parking-web");

    // Cancel from Confirm emits no CancelClone effect.
    let (mut confirm_step, _) = CloneStep::start_confirm(source.clone(), dest.clone());
    assert_eq!(confirm_step.handle(CloneStepEvent::Cancel), None);
    assert_eq!(
        confirm_step,
        CloneStep::Cancelled {
            source: source.clone(),
            destination: dest.clone(),
        }
    );
    assert_eq!(step_title(&confirm_step), "Clone cancelled: acme/parking-web");

    // BackToConfirm from Cancelled re-checks the destination.
    assert_eq!(
        confirm_step.handle(CloneStepEvent::BackToConfirm),
        Some(CloneEffect::CheckDestination(dest.clone()))
    );
    assert!(matches!(confirm_step, CloneStep::Confirm { .. }));

    // Network failure is retryable.
    confirm_step.handle(CloneStepEvent::DestinationChecked {
        path: dest.clone(),
        result: Ok(DestinationState::Free),
    });
    assert!(confirm_step.handle(CloneStepEvent::Confirm).is_some());
    assert_eq!(
        confirm_step.handle(CloneStepEvent::Clone(CloneEvent::Failed(CloneError::Network))),
        None
    );
    assert_eq!(
        confirm_step,
        CloneStep::Failed {
            source: source.clone(),
            destination: dest.clone(),
            error: CloneError::Network,
            can_retry: true,
        }
    );
    assert_eq!(step_title(&confirm_step), "Clone failed: acme/parking-web");

    assert_eq!(
        confirm_step.handle(CloneStepEvent::Retry),
        Some(CloneEffect::StartClone {
            source: source.clone(),
            destination: dest.clone(),
        })
    );

    // DestinationExists failure is not retryable; BackToConfirm works instead.
    assert_eq!(
        confirm_step.handle(CloneStepEvent::Clone(CloneEvent::Failed(CloneError::DestinationExists))),
        None
    );
    assert_eq!(
        confirm_step,
        CloneStep::Failed {
            source: source.clone(),
            destination: dest.clone(),
            error: CloneError::DestinationExists,
            can_retry: false,
        }
    );
    assert_eq!(confirm_step.handle(CloneStepEvent::Retry), None);
    assert_eq!(
        confirm_step.handle(CloneStepEvent::BackToConfirm),
        Some(CloneEffect::CheckDestination(dest.clone()))
    );

    // Cancel from Cloning emits CancelClone.
    confirm_step.handle(CloneStepEvent::DestinationChecked {
        path: dest.clone(),
        result: Ok(DestinationState::Free),
    });
    assert!(confirm_step.handle(CloneStepEvent::Confirm).is_some());
    assert_eq!(
        confirm_step.handle(CloneStepEvent::Cancel),
        Some(CloneEffect::CancelClone)
    );
    assert_eq!(
        confirm_step,
        CloneStep::Cancelled {
            source: source.clone(),
            destination: dest.clone(),
        }
    );

    // Worker-reported CloneError::Cancelled transitions Cloning -> Cancelled without effect.
    let (mut worker_cancel, _) = CloneStep::start_confirm(source.clone(), dest.clone());
    worker_cancel.handle(CloneStepEvent::DestinationChecked {
        path: dest.clone(),
        result: Ok(DestinationState::Free),
    });
    assert!(worker_cancel.handle(CloneStepEvent::Confirm).is_some());
    assert_eq!(
        worker_cancel.handle(CloneStepEvent::Clone(CloneEvent::Failed(CloneError::Cancelled))),
        None
    );
    assert_eq!(
        worker_cancel,
        CloneStep::Cancelled {
            source,
            destination: dest,
        }
    );
}

#[test]
fn state_machine_ignores_wrong_order_events_without_changing_state() {
    let source = sample_source("github.com", "acme", "parking-web", CloneTransport::Https);
    let dest = PathBuf::from("/work/parking-web");

    // In Confirm: Clone events, Retry, BackToConfirm change nothing.
    let (mut confirm, _) = CloneStep::start_confirm(source.clone(), dest.clone());
    let snapshot = confirm.clone();
    for event in [
        CloneStepEvent::Clone(CloneEvent::Stalled),
        CloneStepEvent::Clone(CloneEvent::Done(dest.clone())),
        CloneStepEvent::Retry,
        CloneStepEvent::BackToConfirm,
    ] {
        assert_eq!(confirm.handle(event), None);
        assert_eq!(confirm, snapshot);
    }

    // In Cloning: EditDestination, DestinationChecked, Confirm, Retry, BackToConfirm change nothing.
    let mut cloning = CloneStep::Cloning {
        source: source.clone(),
        destination: dest.clone(),
        progress: None,
        stalled: false,
    };
    let snapshot = cloning.clone();
    for event in [
        CloneStepEvent::EditDestination(PathBuf::from("/work/other")),
        CloneStepEvent::DestinationChecked {
            path: dest.clone(),
            result: Ok(DestinationState::Free),
        },
        CloneStepEvent::Confirm,
        CloneStepEvent::Retry,
        CloneStepEvent::BackToConfirm,
    ] {
        assert_eq!(cloning.handle(event), None);
        assert_eq!(cloning, snapshot);
    }

    // In Done: every event changes nothing.
    let mut done = CloneStep::Done {
        source: source.clone(),
        path: dest.clone(),
    };
    let snapshot = done.clone();
    for event in [
        CloneStepEvent::EditDestination(PathBuf::from("/work/other")),
        CloneStepEvent::DestinationChecked {
            path: dest.clone(),
            result: Ok(DestinationState::Free),
        },
        CloneStepEvent::Confirm,
        CloneStepEvent::Cancel,
        CloneStepEvent::Retry,
        CloneStepEvent::BackToConfirm,
        CloneStepEvent::Clone(CloneEvent::Stalled),
    ] {
        assert_eq!(done.handle(event), None);
        assert_eq!(done, snapshot);
    }

    // In Failed: EditDestination, DestinationChecked, Confirm, Cancel, Clone change nothing.
    let mut failed = CloneStep::Failed {
        source: source.clone(),
        destination: dest.clone(),
        error: CloneError::AuthRequired,
        can_retry: true,
    };
    let snapshot = failed.clone();
    for event in [
        CloneStepEvent::EditDestination(PathBuf::from("/work/other")),
        CloneStepEvent::DestinationChecked {
            path: dest.clone(),
            result: Ok(DestinationState::Free),
        },
        CloneStepEvent::Confirm,
        CloneStepEvent::Cancel,
        CloneStepEvent::Clone(CloneEvent::Done(dest.clone())),
    ] {
        assert_eq!(failed.handle(event), None);
        assert_eq!(failed, snapshot);
    }

    // In Cancelled: late Clone events, Confirm, Cancel, Retry, EditDestination change nothing.
    let mut cancelled = CloneStep::Cancelled {
        source,
        destination: dest.clone(),
    };
    let snapshot = cancelled.clone();
    for event in [
        CloneStepEvent::EditDestination(PathBuf::from("/work/other")),
        CloneStepEvent::DestinationChecked {
            path: dest.clone(),
            result: Ok(DestinationState::Free),
        },
        CloneStepEvent::Confirm,
        CloneStepEvent::Cancel,
        CloneStepEvent::Retry,
        CloneStepEvent::Clone(CloneEvent::Failed(CloneError::Cancelled)),
    ] {
        assert_eq!(cancelled.handle(event), None);
        assert_eq!(cancelled, snapshot);
    }
}

#[test]
fn destination_reason_covers_all_destination_states_and_errors() {
    let source = sample_source("github.com", "acme", "parking-web", CloneTransport::Https);
    let same = sample_source("github.com", "ACME", "Parking-Web", CloneTransport::Ssh);
    let other = sample_source("github.com", "acme", "other-app", CloneTransport::Https);

    assert_eq!(
        destination_reason(&source, &DestinationCheckState::Checking).as_deref(),
        Some("Checking folder...")
    );
    assert_eq!(
        destination_reason(&source, &DestinationCheckState::Checked(DestinationState::Free)),
        None
    );
    assert!(
        destination_reason(&source, &DestinationCheckState::Checked(DestinationState::EmptyFolder))
            .expect("empty folder text")
            .contains("empty")
    );
    assert!(
        destination_reason(
            &source,
            &DestinationCheckState::Checked(DestinationState::ExistingCheckoutOf(same))
        )
        .expect("same checkout text")
        .contains("Open the existing folder")
    );
    assert!(
        destination_reason(
            &source,
            &DestinationCheckState::Checked(DestinationState::ExistingCheckoutOf(other))
        )
        .expect("different checkout text")
        .contains("acme/other-app")
    );
    assert!(
        destination_reason(&source, &DestinationCheckState::Checked(DestinationState::Occupied))
            .expect("occupied text")
            .contains("not empty")
    );
    for err in [
        DestinationError::NotAbsolute,
        DestinationError::InvalidName,
        DestinationError::InsideGitDir,
        DestinationError::ParentNotDirectory,
        DestinationError::ParentNotCreatable,
        DestinationError::Io("permission denied".to_owned()),
    ] {
        assert!(
            !destination_reason(&source, &DestinationCheckState::Invalid(err))
                .expect("invalid text")
                .is_empty()
        );
    }
}

#[test]
fn progress_label_and_clone_error_line_cover_all_kinds() {
    assert_eq!(progress_label(None, false), "Starting clone...");
    assert_eq!(progress_label(None, true), "Waiting for remote...");
    assert_eq!(
        progress_label(
            Some(CloneProgress {
                phase: ClonePhase::CountingObjects,
                percent: None,
            }),
            false
        ),
        "Counting objects"
    );
    assert_eq!(
        progress_label(
            Some(CloneProgress {
                phase: ClonePhase::CompressingObjects,
                percent: Some(15),
            }),
            false
        ),
        "Compressing objects 15%"
    );
    assert_eq!(
        progress_label(
            Some(CloneProgress {
                phase: ClonePhase::ReceivingObjects,
                percent: Some(42),
            }),
            false
        ),
        "Receiving objects 42%"
    );
    assert_eq!(
        progress_label(
            Some(CloneProgress {
                phase: ClonePhase::ResolvingDeltas,
                percent: Some(99),
            }),
            true
        ),
        "Resolving deltas 99% (waiting for remote...)"
    );
    assert_eq!(
        progress_label(
            Some(CloneProgress {
                phase: ClonePhase::UpdatingFiles,
                percent: Some(100),
            }),
            false
        ),
        "Updating files 100%"
    );

    assert!(clone_error_line(&CloneError::AuthRequired).contains("gh auth login"));
    assert!(can_retry_clone_error(&CloneError::AuthRequired));

    assert!(clone_error_line(&CloneError::NotFound).contains("not found"));
    assert!(can_retry_clone_error(&CloneError::NotFound));

    assert!(clone_error_line(&CloneError::DestinationExists).contains("already exists"));
    assert!(!can_retry_clone_error(&CloneError::DestinationExists));

    assert!(clone_error_line(&CloneError::Network).contains("network"));
    assert!(can_retry_clone_error(&CloneError::Network));

    assert!(clone_error_line(&CloneError::Cancelled).contains("cancelled"));
    assert!(!can_retry_clone_error(&CloneError::Cancelled));

    let other_line = clone_error_line(&CloneError::Other(
        "\x1b[31mhttps://u:tok@example.com/a/b bad\x07".to_owned(),
    ));
    assert!(!other_line.contains('\x1b'));
    assert!(!other_line.contains("tok"));
    assert!(other_line.contains("***@example.com"));
    assert!(can_retry_clone_error(&CloneError::Other("x".to_owned())));
    assert_eq!(clone_error_line(&CloneError::Other(String::new())), "Clone failed.");
}

#[test]
fn clone_root_choice_prefers_last_clone_root_else_suggest_clone_root() {
    let temp = TempDir::new().expect("temp home");
    let home = temp.path();
    let github_dir = home.join("github");
    std::fs::create_dir(&github_dir).expect("create github dir");

    let checkouts = vec![
        Checkout {
            path: home.join("code/alpha"),
            name: "alpha".to_owned(),
            remote: Some(RemoteName {
                host: "github.com".to_owned(),
                owner: "acme".to_owned(),
                repo: "alpha".to_owned(),
            }),
            branch: None,
        },
        Checkout {
            path: home.join("code/beta"),
            name: "beta".to_owned(),
            remote: None,
            branch: None,
        },
    ];

    // The suggestion reads the file system, so it is a separate call for a worker thread.
    let suggested = suggested_clone_root(&checkouts, home);
    assert_eq!(suggested, home.join("code"));
    // Without local checkouts, the suggestion is an existing standard folder below home.
    assert_eq!(suggested_clone_root(&[], home), github_dir);

    // (a) When a previous clone happened in this run, its parent folder wins.
    let last_root = home.join("custom-clones");
    assert_eq!(choose_clone_root(Some(&last_root), &suggested), last_root);

    // Relative or empty last_clone_root is ignored.
    assert_eq!(
        choose_clone_root(Some(Path::new("relative/dir")), &suggested),
        suggested
    );
    assert_eq!(choose_clone_root(Some(Path::new("")), &suggested), suggested);

    // (b) Without last_clone_root, the result is the suggestion. The choice reads no folder:
    // a suggestion that does not exist on disk is given back as it is.
    assert_eq!(choose_clone_root(None, &suggested), suggested);
    let absent = home.join("not-on-disk");
    assert_eq!(choose_clone_root(None, &absent), absent);

    let source = sample_source("github.com", "acme", "parking-web", CloneTransport::Https);
    assert_eq!(
        default_clone_destination(&source, Some(&last_root), &suggested),
        last_root.join("parking-web")
    );

    let (step, effect) = CloneStep::start_confirm_for_root(source.clone(), Some(&last_root), &suggested);
    assert_eq!(effect, CloneEffect::CheckDestination(last_root.join("parking-web")));
    assert_eq!(
        step,
        CloneStep::Confirm {
            source,
            destination: last_root.join("parking-web"),
            destination_state: DestinationCheckState::Checking,
        }
    );

    assert_eq!(
        clone_root_from_destination(&last_root.join("parking-web")),
        Some(last_root)
    );
    assert_eq!(clone_root_from_destination(Path::new("relative/repo")), None);
}

#[test]
fn destination_input_resolves_names_below_the_suggested_folder_and_expands_home() {
    let base = Path::new("/home/demo/github");
    let home = Some(Path::new("/home/demo"));

    assert_eq!(
        resolve_destination_input(" accesspad ", base, home),
        PathBuf::from("/home/demo/github/accesspad")
    );
    assert_eq!(
        resolve_destination_input("finter/accesspad", base, home),
        PathBuf::from("/home/demo/github/finter/accesspad")
    );
    assert_eq!(
        resolve_destination_input("~/work/accesspad", base, home),
        PathBuf::from("/home/demo/work/accesspad")
    );
    assert_eq!(resolve_destination_input("~", base, home), PathBuf::from("/home/demo"));
    assert_eq!(
        resolve_destination_input("/srv/accesspad", base, home),
        PathBuf::from("/srv/accesspad")
    );

    // Text that cannot resolve stays relative, so the destination check refuses it.
    assert_eq!(resolve_destination_input("", base, home), PathBuf::new());
    assert_eq!(
        resolve_destination_input("~other/x", base, home),
        PathBuf::from("~other/x")
    );
    assert_eq!(resolve_destination_input("~/x", base, None), PathBuf::from("~/x"));
    assert_eq!(
        resolve_destination_input("x", Path::new("relative"), home),
        PathBuf::from("x")
    );
    // `..` resolves, and the destination check refuses it.
    assert_eq!(
        resolve_destination_input("../x", base, home),
        PathBuf::from("/home/demo/github/../x")
    );
    assert_eq!(
        check_destination(&resolve_destination_input("../x", base, home)),
        Err(DestinationError::InvalidName)
    );
}
