//! A direct home settings check can use the live account workbench only
//! after the settings worker has verified its configuration and revision.
use super::{Action, Config, HomeSettingsJob, Outcome, Snapshot, testing::HostTests};
use crate::browser::remote_usage::testing::{Access, Capacity, Product, TestAccess, TestCheck};
use crate::remote_browser_credential::CredentialWorkbench;
use horizon_hub::HomeSettingsCall;
use horizon_sync_protocol::{HomePlanError as Problem, HomeTestLoad, HomeTestRow as Row, home_test_row::State};

fn encode(row: &TestAccess) -> Row {
    let state = if let Some(c) = row.capacity {
        State::Counts(HomeTestLoad {
            running: c.running,
            allowed: c.allowed,
            queued: c.queued,
        })
    } else {
        let error = match row.access {
            Access::NotConnected => Problem::NotConnected,
            Access::CredentialsMissing => Problem::CredentialsMissing,
            Access::Locked => Problem::Locked,
            Access::StoreUnavailable => Problem::StoreUnavailable,
            Access::Denied => Problem::Denied,
            Access::Unsupported => Problem::Unsupported,
            Access::Unknown | Access::NoCapacity | Access::Busy | Access::Available => Problem::Unknown,
        };
        State::Error(error as i32)
    };
    Row {
        mobile: row.product == Product::AppAutomate,
        profile: row.profile.clone().unwrap_or_default(),
        web_targets: u32::try_from(row.web_targets).unwrap_or(u32::MAX),
        state: Some(state),
    }
}

fn decode(row: &Row) -> TestAccess {
    let mut capacity = None;
    let access = match row.state {
        Some(State::Counts(c)) => {
            let value = Capacity {
                running: c.running,
                allowed: c.allowed,
                queued: c.queued,
            };
            capacity = Some(value);
            value.access()
        }
        Some(State::Error(error)) => match Problem::try_from(error) {
            Ok(Problem::NotConnected) => Access::NotConnected,
            Ok(Problem::CredentialsMissing) => Access::CredentialsMissing,
            Ok(Problem::Locked) => Access::Locked,
            Ok(Problem::StoreUnavailable) => Access::StoreUnavailable,
            Ok(Problem::Denied) => Access::Denied,
            Ok(Problem::Unsupported) => Access::Unsupported,
            _ => Access::Unknown,
        },
        None => Access::Unknown,
    };
    TestAccess {
        product: if row.mobile {
            Product::AppAutomate
        } else {
            Product::Automate
        },
        profile: (!row.profile.is_empty()).then(|| row.profile.clone()),
        access,
        capacity,
        web_targets: row.web_targets as usize,
    }
}

pub fn test_results(snapshot: &Snapshot) -> impl Iterator<Item = TestAccess> + '_ {
    snapshot.test_results.iter().map(decode)
}

pub struct HomeTestCheck {
    call: HomeSettingsCall,
    snapshot: Snapshot,
    check: TestCheck,
}

impl HomeSettingsJob {
    #[must_use]
    pub fn is_test_check(&self) -> bool {
        matches!(self.call.request().action, Some(Action::CheckTests(true)))
    }

    /// On failure the original caller gets one reply. Only an admitted
    /// request reaches the provider worker pool.
    #[must_use]
    pub fn begin_test_check(
        self,
        result: Result<Snapshot, Outcome>,
        config: &Config,
        credentials: &CredentialWorkbench,
    ) -> Option<HomeTestCheck> {
        let snapshot = result.and_then(|snapshot| {
            if !self.is_test_check() || self.tests.is_none() || !self.call.active() {
                return Err(Outcome::Busy);
            }
            let reply = HostTests::new(credentials, config).attach(snapshot, config)?;
            if self.call.request().revision != reply.revision {
                return Err(Outcome::Stale);
            }
            if config.browser.remote.providers.len() > 128 {
                return Err(Outcome::Failed);
            }
            Ok(reply)
        });
        match snapshot {
            Err(error) => {
                self.call.finish(Err(error));
                None
            }
            Ok(snapshot) => HomeTestCheck {
                call: self.call,
                snapshot,
                check: TestCheck::start(&config.browser.remote, credentials),
            }
            .poll(config, credentials),
        }
    }
}

impl HomeTestCheck {
    /// Continue on a later tick until the account check has finished.
    #[must_use]
    pub fn poll(mut self, config: &Config, credentials: &CredentialWorkbench) -> Option<Self> {
        let remaining = self.call.remaining();
        if remaining.is_zero() {
            self.call.finish(Err(Outcome::Failed));
        } else if !self.check.matches(&config.browser.remote, credentials) {
            self.call.finish(Err(Outcome::Stale));
        } else if self.check.ready_for_home(remaining) {
            self.snapshot.test_results = self.check.rows().iter().map(encode).collect();
            self.call.finish(Ok(self.snapshot));
        } else {
            return Some(self);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sync_home_settings_plan_answers_keep_the_same_product_and_next_step() {
        for access in [
            Access::NotConnected,
            Access::CredentialsMissing,
            Access::Locked,
            Access::StoreUnavailable,
            Access::Denied,
            Access::Unsupported,
            Access::Unknown,
            Access::NoCapacity,
            Access::Busy,
            Access::Available,
        ] {
            let capacity = match access {
                Access::NoCapacity => Some(Capacity {
                    allowed: 0,
                    running: 0,
                    queued: 0,
                }),
                Access::Busy => Some(Capacity {
                    allowed: 3,
                    running: 2,
                    queued: 1,
                }),
                Access::Available => Some(Capacity {
                    allowed: 2,
                    running: 1,
                    queued: 0,
                }),
                _ => None,
            };
            for product in [Product::Automate, Product::AppAutomate] {
                let web = product == Product::Automate;
                let row = TestAccess {
                    product,
                    profile: web.then(|| "qa".into()),
                    access,
                    capacity,
                    web_targets: usize::from(web),
                };
                let decoded = decode(&encode(&row));
                assert_eq!(decoded, row);
                assert_eq!(decoded.next_step(), row.next_step());
            }
        }
    }
}
