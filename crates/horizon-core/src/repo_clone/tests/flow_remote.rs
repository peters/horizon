use std::path::PathBuf;

use horizon_sync_protocol::{RepoCloneDestinationState, RepoCloneErrorKind, RepoClonePhase};

use crate::repo_clone::flow::{
    CloneEffect, CloneStep, CloneStepEvent, ConfirmAction, DestinationCheckState, HOME_TOO_OLD_CLONE_NOTICE,
    HomeRepoCloneAvailability, MAX_GITHUB_ROWS, abbreviate_remote_home, clone_error_line, destination_reason,
    expand_remote_tilde, home_github_section_rows, home_github_status_line, home_pasted_clone_row,
    home_pasted_old_home_notice, map_remote_clone_error, map_remote_destination_state, map_remote_probe_error,
    map_remote_progress, remote_clone_error_line, remote_refusal_can_retry, remote_refusal_message,
    remote_workspace_name,
};
use crate::repo_clone::{CloneError, ClonePhase, CloneProgress, parse_clone_source};
use crate::sync::{RepoCloneProbeError, RepoCloneRefusalReason, RepoSearchError, RepoSearchRow};

fn sample_source() -> crate::repo_clone::CloneSource {
    parse_clone_source("https://github.com/acme/parking-web.git").expect("valid source")
}

#[test]
fn home_github_section_rows_caps_at_max_and_abbreviates_local_path() {
    let mut rows = Vec::new();
    for i in 0..12 {
        rows.push(RepoSearchRow {
            name_with_owner: format!("acme/repo-{i}"),
            description: format!("Repo {i}\nwith newline"),
            is_private: i % 2 == 0,
            is_fork: i % 3 == 0,
            local_path: (i == 0).then(|| "/home/demo/github/repo-0".to_owned()),
        });
    }
    rows.push(RepoSearchRow {
        name_with_owner: "not valid / name".to_owned(),
        description: String::new(),
        is_private: false,
        is_fork: false,
        local_path: None,
    });

    let mapped = home_github_section_rows(&rows, Some("/home/demo"));
    assert_eq!(mapped.len(), MAX_GITHUB_ROWS);
    assert_eq!(mapped[0].owner_repo, "acme/repo-0");
    assert_eq!(mapped[0].description.as_deref(), Some("Repo 0 with newline"));
    assert!(mapped[0].is_private);
    assert!(mapped[0].fork);
    assert_eq!(mapped[0].local_path.as_deref(), Some("/home/demo/github/repo-0"));
    assert_eq!(mapped[0].local_display_path.as_deref(), Some("~/github/repo-0"));
    assert!(mapped[1].local_path.is_none());
    assert!(mapped[1].local_display_path.is_none());
}

#[test]
fn home_github_status_line_covers_every_search_error() {
    assert_eq!(
        home_github_status_line(None, true).as_deref(),
        Some("Loading GitHub repositories on the home...")
    );
    assert_eq!(home_github_status_line(None, false), None);
    assert_eq!(
        home_github_status_line(Some(RepoSearchError::Loading), false).as_deref(),
        Some("Loading GitHub repositories on the home...")
    );
    assert_eq!(
        home_github_status_line(Some(RepoSearchError::GhMissing), false).as_deref(),
        Some("Install GitHub CLI (gh) on the home to list repositories, or paste a Git URL.")
    );
    assert_eq!(
        home_github_status_line(Some(RepoSearchError::GhSignedOut), false).as_deref(),
        Some("Sign in with `gh auth login` on the home to list repositories, or paste a Git URL.")
    );
    assert_eq!(
        home_github_status_line(Some(RepoSearchError::GhFailed), false).as_deref(),
        Some("Could not load GitHub repositories on the home.")
    );
    assert_eq!(
        home_github_status_line(Some(RepoSearchError::HomeTooOld), false).as_deref(),
        Some(HOME_TOO_OLD_CLONE_NOTICE)
    );
    assert_eq!(
        home_github_status_line(Some(RepoSearchError::HomeOffline), false).as_deref(),
        Some("The home is offline.")
    );
    assert_eq!(home_github_status_line(Some(RepoSearchError::RoleDenied), false), None);
    assert_eq!(home_github_status_line(Some(RepoSearchError::Superseded), false), None);
}

#[test]
fn home_pasted_clone_row_and_old_home_notice_rules() {
    let row = home_pasted_clone_row("https://github.com/acme/parking-web", false).expect("pasted url");
    assert_eq!(row.label, "Clone acme/parking-web to the home");

    // Shorthand allowed only when no home folder matched.
    assert!(home_pasted_clone_row("acme/parking-web", false).is_some());
    assert!(home_pasted_clone_row("acme/parking-web", true).is_none());
    // Explicit URL always works even when a folder matched.
    assert!(home_pasted_clone_row("https://github.com/acme/parking-web", true).is_some());

    // Old home notice only for OldHomeOrHub with valid clone source.
    assert_eq!(
        home_pasted_old_home_notice(
            "https://github.com/acme/parking-web",
            HomeRepoCloneAvailability::OldHomeOrHub,
            false
        ),
        Some(HOME_TOO_OLD_CLONE_NOTICE)
    );
    assert_eq!(
        home_pasted_old_home_notice(
            "https://github.com/acme/parking-web",
            HomeRepoCloneAvailability::RoleDenied,
            false
        ),
        None
    );
    assert_eq!(
        home_pasted_old_home_notice(
            "https://github.com/acme/parking-web",
            HomeRepoCloneAvailability::Available,
            false
        ),
        None
    );
    assert_eq!(
        home_pasted_old_home_notice("just-a-folder", HomeRepoCloneAvailability::OldHomeOrHub, false),
        None
    );
}

#[test]
fn remote_tilde_abbreviate_and_expand_use_only_known_home() {
    assert_eq!(abbreviate_remote_home("/home/demo", Some("/home/demo")), "~");
    assert_eq!(
        abbreviate_remote_home("/home/demo/github/app", Some("/home/demo/")),
        "~/github/app"
    );
    assert_eq!(
        abbreviate_remote_home("/home/demo2/github/app", Some("/home/demo")),
        "/home/demo2/github/app"
    );
    assert_eq!(abbreviate_remote_home("/srv/app", None), "/srv/app");

    assert_eq!(
        expand_remote_tilde("~", Some("/home/demo")),
        PathBuf::from("/home/demo")
    );
    assert_eq!(
        expand_remote_tilde("~/github/app", Some("/home/demo")),
        PathBuf::from("/home/demo/github/app")
    );
    assert_eq!(expand_remote_tilde("~/github/app", None), PathBuf::from("~/github/app"));
}

fn confirm_destination(step: &CloneStep) -> (PathBuf, DestinationCheckState) {
    let CloneStep::Confirm {
        destination,
        destination_state,
        ..
    } = step
    else {
        panic!("the step must be in confirm");
    };
    (destination.clone(), destination_state.clone())
}

#[test]
fn remote_suggestion_that_arrives_after_an_edit_is_dropped() {
    let source = sample_source();
    let suggestion = || CloneStepEvent::RemoteDestinationProbed {
        destination: PathBuf::from("/home/demo/github/parking-web"),
        state: map_remote_destination_state(&source, RepoCloneDestinationState::Free),
        fill_destination: true,
    };

    // The person types a folder before the first suggestion arrives.
    let (mut step, _) = CloneStep::start_confirm_remote(source.clone());
    let typed = PathBuf::from("/home/demo/code/app");
    let _ = step.handle(CloneStepEvent::EditDestination(typed.clone()));
    let _ = step.handle(suggestion());
    assert_eq!(
        confirm_destination(&step),
        (typed.clone(), DestinationCheckState::Checking)
    );
    assert_eq!(step.confirm_action(), None);

    // The probe of the typed folder still applies.
    let _ = step.handle(CloneStepEvent::RemoteDestinationProbed {
        destination: typed.clone(),
        state: map_remote_destination_state(&source, RepoCloneDestinationState::Free),
        fill_destination: false,
    });
    assert_eq!(step.confirm_action(), Some(ConfirmAction::Clone));
    assert_eq!(confirm_destination(&step).0, typed);

    // The person clears the field: a late suggestion or a reply for another
    // folder does not fill it.
    let (mut step, _) = CloneStep::start_confirm_remote(source.clone());
    let _ = step.handle(CloneStepEvent::EditDestination(PathBuf::new()));
    let _ = step.handle(suggestion());
    let _ = step.handle(CloneStepEvent::RemoteDestinationProbed {
        destination: PathBuf::from("/home/demo/github/parking-web"),
        state: map_remote_destination_state(&source, RepoCloneDestinationState::Free),
        fill_destination: false,
    });
    assert_eq!(
        confirm_destination(&step),
        (PathBuf::new(), DestinationCheckState::Checking)
    );
    assert_eq!(step.confirm_action(), None);
}

#[test]
fn remote_destination_states_and_probe_errors_map_cleanly() {
    let source = sample_source();
    let (mut step, effect) = CloneStep::start_confirm_remote(source.clone());
    assert_eq!(effect, CloneEffect::CheckDestination(PathBuf::new()));
    assert_eq!(step.confirm_action(), None);

    // Initial probe fills destination and marks Free -> Clone action enabled.
    step.handle(CloneStepEvent::RemoteDestinationProbed {
        destination: PathBuf::from("/home/demo/github/parking-web"),
        state: map_remote_destination_state(&source, RepoCloneDestinationState::Free),
        fill_destination: true,
    });
    assert_eq!(step.confirm_action(), Some(ConfirmAction::Clone));

    // ExistingSameRepo -> OpenExisting.
    let same = map_remote_destination_state(&source, RepoCloneDestinationState::ExistingSameRepo);
    assert_eq!(
        destination_reason(&source, &same).as_deref(),
        Some("This repository is already cloned here. Open the existing folder instead.")
    );
    step.handle(CloneStepEvent::RemoteDestinationProbed {
        destination: PathBuf::from("/home/demo/github/parking-web"),
        state: same,
        fill_destination: false,
    });
    assert_eq!(step.confirm_action(), Some(ConfirmAction::OpenExisting));

    // ExistingOtherRepo -> blocked with clear text.
    let other = map_remote_destination_state(&source, RepoCloneDestinationState::ExistingOtherRepo);
    assert_eq!(
        destination_reason(&source, &other).as_deref(),
        Some("Folder already holds another repository. Choose a different folder.")
    );
    step.handle(CloneStepEvent::RemoteDestinationProbed {
        destination: PathBuf::from("/home/demo/github/parking-web"),
        state: other,
        fill_destination: false,
    });
    assert_eq!(step.confirm_action(), None);

    // Probe error mapping.
    assert_eq!(map_remote_probe_error(RepoCloneProbeError::Superseded), None);
    assert_eq!(
        map_remote_probe_error(RepoCloneProbeError::HomeTooOld).as_deref(),
        Some(HOME_TOO_OLD_CLONE_NOTICE)
    );
}

#[test]
fn remote_clone_error_lines_name_the_home() {
    assert_eq!(
        remote_clone_error_line(&CloneError::AuthRequired),
        "Authentication failed on the home. Sign in with `gh auth login` on the home, or check its Git credentials \
         and SSH keys."
    );
    assert_eq!(
        remote_clone_error_line(&CloneError::Network),
        "The home could not reach the remote host. Check the network connection of the home."
    );
    for error in [
        CloneError::NotFound,
        CloneError::DestinationExists,
        CloneError::Other("fatal: disk full".to_owned()),
    ] {
        assert_eq!(remote_clone_error_line(&error), clone_error_line(&error));
    }
}

#[test]
fn remote_progress_errors_and_refusals_map_every_variant() {
    assert_eq!(
        map_remote_progress(Some(RepoClonePhase::ReceivingObjects), Some(42)),
        Some(CloneProgress {
            phase: ClonePhase::ReceivingObjects,
            percent: Some(42),
        })
    );
    assert_eq!(map_remote_progress(Some(RepoClonePhase::Unspecified), Some(10)), None);
    assert_eq!(map_remote_progress(None, Some(10)), None);

    // Detail shown only for Other and sanitized to one line.
    assert_eq!(
        map_remote_clone_error(RepoCloneErrorKind::AuthRequired, Some("ignored secret")),
        CloneError::AuthRequired
    );
    assert_eq!(
        map_remote_clone_error(RepoCloneErrorKind::NotFound, Some("ignored")),
        CloneError::NotFound
    );
    assert_eq!(
        map_remote_clone_error(RepoCloneErrorKind::DestinationExists, Some("ignored")),
        CloneError::DestinationExists
    );
    assert_eq!(
        map_remote_clone_error(RepoCloneErrorKind::Network, Some("ignored")),
        CloneError::Network
    );
    assert_eq!(
        map_remote_clone_error(RepoCloneErrorKind::Other, Some("fatal: line1\nline2")),
        CloneError::Other("fatal: line1 line2".to_owned())
    );
    assert_eq!(
        clone_error_line(&map_remote_clone_error(
            RepoCloneErrorKind::Unspecified,
            Some("ignored")
        )),
        "Clone failed."
    );

    // Refusals.
    assert!(remote_refusal_can_retry(RepoCloneRefusalReason::Busy));
    assert!(!remote_refusal_can_retry(RepoCloneRefusalReason::RoleDenied));
    assert!(!remote_refusal_can_retry(RepoCloneRefusalReason::Destination));
    assert!(remote_refusal_message(RepoCloneRefusalReason::Busy, None).contains("already runs a clone"));
    assert_eq!(
        remote_refusal_message(
            RepoCloneRefusalReason::Destination,
            Some(RepoCloneDestinationState::Occupied)
        ),
        "Folder already exists and is not empty. Choose a different folder."
    );
    assert_eq!(
        remote_refusal_message(RepoCloneRefusalReason::HomeTooOld, None),
        HOME_TOO_OLD_CLONE_NOTICE
    );
    assert_eq!(
        remote_workspace_name("/home/demo/github/custom-name/", &sample_source()),
        "custom-name"
    );
    assert_eq!(remote_workspace_name("/", &sample_source()), "parking-web");
}
