//! The full subscriber sees a value-free copy of the pending decision.
//! It can only reply to the current ticket. It cannot supply the actual test.
use super::{Action, Config, HomeSettingsJob, Outcome, Snapshot, testing::HostTests};
use crate::Board;
use crate::mobile_build::testing::desk::{Decision, Desk, Review};
use crate::remote_browser_credential::CredentialWorkbench;
use horizon_sync_protocol::{HomeAppDecision as Vote, HomeAppReply, MAX_HOME_APP_REVIEW_BYTES};

pub(super) fn action(ticket: String, decision: Decision) -> Action {
    let vote = match decision {
        Decision::Allow => Vote::Allow,
        Decision::Decline => Vote::Decline,
        Decision::Stop => Vote::Stop,
        Decision::Acknowledge => Vote::Acknowledge,
    };
    Action::AppDecision(HomeAppReply {
        ticket,
        decision: vote as i32,
    })
}

/// # Errors
/// Return a fixed error if a peer sent an inconsistent review.
pub fn app_review(snapshot: &Snapshot) -> Result<Option<Review>, Outcome> {
    if snapshot.app_review.is_empty() {
        return Ok(None);
    }
    if snapshot.app_review.len() > MAX_HOME_APP_REVIEW_BYTES
        || snapshot
            .tests
            .is_none_or(|t| !t.can_review || t.version != super::HOME_TEST_CONNECTIONS_VERSION)
    {
        return Err(Outcome::Invalid);
    }
    let view: Review = serde_json::from_slice(&snapshot.app_review).map_err(|_| Outcome::Invalid)?;
    if !view.valid() {
        return Err(Outcome::Invalid);
    }
    Ok(Some(view))
}

impl HomeSettingsJob {
    #[must_use]
    pub fn is_app_view(&self) -> bool {
        matches!(
            self.call.request().action,
            Some(Action::Inspect(true) | Action::AppDecision(_))
        )
    }

    /// The settings worker checked the saved settings. Apply an explicit
    /// decision only on the active host and after an exact live check.
    pub fn finish_app_view(
        self,
        result: Result<Snapshot, Outcome>,
        config: &Config,
        credentials: &CredentialWorkbench,
        desk: &mut Desk,
        board: &Board,
    ) {
        let response = result.and_then(|snapshot| {
            if !self.is_app_view() || !self.call.active() || self.tests.is_none() {
                return Err(Outcome::Busy);
            }
            let mut snapshot = HostTests::new(credentials, config).attach(snapshot, config)?;
            desk.poll(board, credentials);
            let request = self.call.request();
            if let Some(Action::AppDecision(item)) = &request.action {
                if request.revision != snapshot.revision {
                    return Err(Outcome::Stale);
                }
                if !self.call.active() {
                    return Err(Outcome::Busy);
                }
                apply_decision(item, desk, board, credentials)?;
            }
            if let Some(review) = desk.review() {
                if !review.valid() {
                    return Err(Outcome::Invalid);
                }
                snapshot.app_review = serde_json::to_vec(review).map_err(|_| Outcome::Failed)?;
                if snapshot.app_review.len() > MAX_HOME_APP_REVIEW_BYTES {
                    return Err(Outcome::Invalid);
                }
            }
            Ok(snapshot)
        });
        self.call.finish(response);
    }
}

fn apply_decision(
    item: &HomeAppReply,
    desk: &mut Desk,
    board: &Board,
    credentials: &CredentialWorkbench,
) -> Result<(), Outcome> {
    let decision = match item.decision() {
        Vote::Allow => Decision::Allow,
        Vote::Decline => Decision::Decline,
        Vote::Stop => Decision::Stop,
        Vote::Acknowledge => Decision::Acknowledge,
        Vote::Unspecified => return Err(Outcome::Invalid),
    };
    desk.decide(board, credentials, &item.ticket, decision)
        .map_err(|_| Outcome::Stale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobile_build::testing::desk::{Command, Phase, app_test_proposal};

    #[test]
    fn sync_home_settings_app_decision_consumes_only_the_displayed_ticket() {
        let (_dir, board, id, credentials, mut desk) = app_test_proposal();
        let ticket = desk.review().expect("requested").ticket.clone();
        let Action::AppDecision(mut answer) = action(ticket, Decision::Decline) else {
            panic!("expected a decision");
        };
        let mut malformed = answer.clone();
        malformed.decision = i32::MAX;
        assert_eq!(
            apply_decision(&malformed, &mut desk, &board, &credentials),
            Err(Outcome::Invalid)
        );
        assert_eq!(apply_decision(&answer, &mut desk, &board, &credentials), Ok(()));
        assert_eq!(
            desk.request(&board, id, &credentials, Command::Status {}).phase,
            Phase::Declined
        );
        answer.decision = Vote::Allow as i32;
        assert_eq!(
            apply_decision(&answer, &mut desk, &board, &credentials),
            Err(Outcome::Stale)
        );
        assert!(desk.review().is_none());
        assert!(!desk.working());
    }
}
