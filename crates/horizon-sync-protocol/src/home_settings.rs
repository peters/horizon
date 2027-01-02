//! Only sealed values travel to a home. A reply can contain presence flags, never values.
use crate::{
    HomeSettingsAction as Action, HomeSettingsOutcome as Outcome, HomeSettingsReply, HomeSettingsRequest,
    MAX_DEVICE_H264_FPS, MIN_DEVICE_FPS, ProtocolValidationError as Invalid, validate_sync_id,
};
use std::collections::HashSet;

pub const CAPABILITY_HOME_SETTINGS_V1: &str = "home-settings-v1";
pub const HOME_TEST_CONNECTIONS_VERSION: u32 = 1;
pub const MAX_HOME_APP_REVIEW_BYTES: usize = 4096;
const MAX_PAIR_BYTES: usize = 2 * MAX_HOME_SECRET_VALUE_BYTES + 128;
pub const MAX_HOME_SECRET_NAMES: usize = 64;
pub const MAX_HOME_SECRET_NAME_BYTES: usize = 64;
pub const MAX_HOME_SECRET_VALUE_BYTES: usize = 16_384;
pub const HOME_SETTINGS_KEY_BYTES: usize = 32;
pub const MAX_HOME_BROWSER_ROUTES: usize = 32;
pub const MAX_HOME_BROWSER_ROUTE_NAME_BYTES: usize = 64;
pub const MAX_HOME_BROWSER_PROXY_BYTES: usize = 512;
// Sealed box overhead, revision, replace flag and NUL-terminated name.
const FIXED_BYTES: usize = 48 + 8 + 1 + 1;

#[must_use]
pub fn valid_home_secret_identifier(text: &str) -> bool {
    text.len() <= MAX_HOME_SECRET_NAME_BYTES
        && text.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && text
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Check the structural shape of a browser route name. The home also checks
/// the proxy address with its browser route parser.
#[must_use]
pub fn valid_home_browser_route_name(text: &str) -> bool {
    text.len() <= MAX_HOME_BROWSER_ROUTE_NAME_BYTES
        && text != "direct"
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
        && text
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn valid_home_browser_proxy(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    !text.is_empty()
        && text.len() <= MAX_HOME_BROWSER_PROXY_BYTES
        && !text.chars().any(char::is_control)
        && (lower.starts_with("socks5://") || lower.starts_with("http://") || lower.starts_with("https://"))
}

fn valid_home_browser_routes(routes: &crate::HomeBrowserRoutes) -> bool {
    let mut names = HashSet::new();
    routes.routes.len() <= MAX_HOME_BROWSER_ROUTES
        && routes.routes.iter().all(|route| {
            valid_home_browser_route_name(&route.name)
                && valid_home_browser_proxy(&route.proxy)
                && names.insert(route.name.as_str())
        })
        && routes
            .default_route
            .as_deref()
            .is_none_or(|name| name == "direct" || names.contains(name))
}

impl crate::HomeTestNames {
    /// Only a dedicated, matching pair. A caller cannot repurpose an
    /// unrelated secret as an account on a different service.
    #[must_use]
    pub fn is_test_pair(&self) -> bool {
        let Some(prefix) = self.username.strip_suffix("BROWSERSTACK_USERNAME") else {
            return false;
        };
        valid_home_secret_identifier(&self.username)
            && valid_home_secret_identifier(&self.access_key)
            && (prefix.is_empty() || prefix.ends_with('_'))
            && self.access_key.strip_suffix("BROWSERSTACK_ACCESS_KEY") == Some(prefix)
    }
}

impl crate::HomeTestEdit {
    fn valid(&self) -> bool {
        use crate::home_test_edit::Source;
        (self.websites || self.apps)
            && match &self.source {
                Some(Source::Names(names) | Source::Remember(names)) => names.is_test_pair(),
                Some(Source::SealedPair(bytes)) => (64..=MAX_PAIR_BYTES).contains(&bytes.len()),
                Some(Source::Disconnect(true)) => true,
                _ => false,
            }
    }
}

impl HomeSettingsRequest {
    /// # Errors
    /// Returns a fixed error for malformed actions. The home checks reserved names and the sealed content.
    pub fn validate(&self) -> Result<(), Invalid> {
        validate_sync_id(&self.node_id, "home_settings.node_id")?;
        let valid = match self.action.as_ref() {
            Some(Action::Inspect(true)) => self.revision == 0,
            Some(Action::AppDecision(item)) => {
                self.revision != 0
                    && item.ticket.len() == 32
                    && item.ticket.bytes().all(|b| b.is_ascii_hexdigit())
                    && item.decision() != crate::HomeAppDecision::Unspecified
            }
            Some(Action::CheckTests(true) | Action::Agents(_)) => self.revision != 0,
            Some(Action::Streaming(v)) => {
                self.revision != 0 && (MIN_DEVICE_FPS..=MAX_DEVICE_H264_FPS).contains(&v.max_fps)
            }
            Some(Action::Store(s)) => {
                let base = FIXED_BYTES + s.name.len();
                self.revision != 0
                    && valid_home_secret_identifier(&s.name)
                    && (base + 1..=base + MAX_HOME_SECRET_VALUE_BYTES).contains(&s.sealed_value.len())
            }
            Some(Action::Remove(n)) => self.revision != 0 && valid_home_secret_identifier(n),
            Some(Action::Tests(edit)) => self.revision != 0 && edit.valid(),
            Some(Action::BrowserRoutes(routes)) => self.revision != 0 && valid_home_browser_routes(routes),
            _ => false,
        };
        (self.request_id > 0 && valid)
            .then_some(())
            .ok_or(Invalid::InvalidPayload("home_settings.request"))
    }
}

fn valid_test_rows(snapshot: &crate::HomeSettingsSnapshot) -> bool {
    use crate::{HomePlanError, home_test_row::State};
    let rows = &snapshot.test_results;
    if rows.is_empty() {
        return true;
    }
    if !(2..=129).contains(&rows.len()) || !snapshot.tests.is_some_and(|t| t.can_check) {
        return false;
    }
    let mut profiles = HashSet::new();
    for (index, row) in rows.iter().enumerate() {
        if row.mobile != (index + 1 == rows.len()) {
            return false;
        }
        if row.mobile {
            if !row.profile.is_empty() || row.web_targets != 0 {
                return false;
            }
        } else if row.profile.len() > 256
            || row.profile.chars().any(char::is_control)
            || (row.profile.is_empty() && (rows.len() != 2 || row.web_targets != 0))
            || !profiles.insert(&row.profile)
        {
            return false;
        }
        match row.state {
            Some(State::Counts(_)) if row.mobile || !row.profile.is_empty() => {}
            Some(State::Error(error))
                if HomePlanError::try_from(error).is_ok_and(|e| e != HomePlanError::Unspecified) => {}
            _ => return false,
        }
    }
    true
}

impl HomeSettingsReply {
    pub(crate) fn validate(&self) -> Result<(), Invalid> {
        let invalid = Invalid::InvalidPayload("home_settings.reply");
        if self.request_id == 0 || self.outcome() == Outcome::Unspecified {
            return Err(invalid);
        }
        if self.outcome() != Outcome::Ok {
            return self.snapshot.is_none().then_some(()).ok_or(invalid);
        }
        let Some(s) = self.snapshot.as_ref() else {
            return Err(invalid);
        };
        let mut names = HashSet::new();
        if s.revision == 0
            || !valid_test_rows(s)
            || s.browser_routes
                .as_ref()
                .is_some_and(|routes| !valid_home_browser_routes(routes))
            || s.app_review.len() > MAX_HOME_APP_REVIEW_BYTES
            || (!s.app_review.is_empty()
                && s.tests
                    .is_none_or(|t| !t.can_review || t.version != HOME_TEST_CONNECTIONS_VERSION))
            || s.public_key.len() != HOME_SETTINGS_KEY_BYTES
            || s.tests.is_some_and(|tests| {
                tests.version == 0 || (!tests.can_remember && (tests.web_remembered || tests.apps_remembered))
            })
            || s.agents.is_none()
            || !s
                .streaming
                .is_some_and(|v| (MIN_DEVICE_FPS..=MAX_DEVICE_H264_FPS).contains(&v.max_fps))
            || s.secrets.len() > MAX_HOME_SECRET_NAMES
            || !s
                .secrets
                .iter()
                .all(|entry| valid_home_secret_identifier(&entry.name) && names.insert(&entry.name))
        {
            return Err(invalid);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HomeAgentOptions, HomeSecretStatus, HomeSecretWrite, HomeSettingsSnapshot, HomeStreamingOptions};

    #[test]
    fn sync_remember_requires_a_product_and_a_dedicated_matching_home_pair() {
        use crate::{HomeTestEdit, HomeTestNames, home_test_edit::Source};
        let valid = |websites, key: &str| {
            HomeTestEdit {
                websites,
                apps: false,
                source: Some(Source::Remember(HomeTestNames {
                    username: "QA_BROWSERSTACK_USERNAME".into(),
                    access_key: key.into(),
                })),
            }
            .valid()
        };
        assert!(valid(true, "QA_BROWSERSTACK_ACCESS_KEY"));
        assert!(!valid(false, "QA_BROWSERSTACK_ACCESS_KEY"));
        assert!(!valid(true, "OTHER_BROWSERSTACK_ACCESS_KEY"));
        assert!(!valid(true, "QA_PRIVATE_KEY"));
    }

    #[test]
    fn sync_home_settings_plan_rows_require_unique_profiles_and_one_app_result() {
        use crate::{HomePlanError, HomeTestConnections, HomeTestRow, home_test_row::State};
        let row = HomeTestRow {
            state: Some(State::Error(HomePlanError::NotConnected as i32)),
            ..Default::default()
        };
        let mobile = HomeTestRow {
            mobile: true,
            ..row.clone()
        };
        let mut snapshot = HomeSettingsSnapshot {
            tests: Some(HomeTestConnections {
                can_check: true,
                version: HOME_TEST_CONNECTIONS_VERSION,
                ..Default::default()
            }),
            test_results: vec![row.clone(), mobile],
            ..Default::default()
        };
        assert!(valid_test_rows(&snapshot));
        snapshot.test_results[0].state = Some(State::Error(999));
        assert!(!valid_test_rows(&snapshot));
        let mut web = row;
        web.profile = "qa".into();
        snapshot.test_results[0] = web.clone();
        snapshot.test_results.insert(0, web);
        assert!(!valid_test_rows(&snapshot));
        snapshot.test_results[0].profile = "second".into();
        assert!(valid_test_rows(&snapshot));
        snapshot.test_results.pop();
        assert!(!valid_test_rows(&snapshot));
    }

    #[test]
    fn sync_home_settings_app_wire_accepts_only_known_decisions_and_exact_tickets() {
        use crate::{HomeAppDecision, HomeAppReply};
        let valid = |ticket: String, decision: i32, revision: u64| {
            HomeSettingsRequest {
                request_id: 1,
                node_id: "home".into(),
                revision,
                action: Some(Action::AppDecision(HomeAppReply { ticket, decision })),
            }
            .validate()
            .is_ok()
        };
        let allow = HomeAppDecision::Allow as i32;
        assert!(valid("a".repeat(32), allow, 1));
        assert!(!valid("a".repeat(32), allow, 0));
        assert!(!valid("g".repeat(32), allow, 1));
        assert!(!valid("1".repeat(33), allow, 1));
        assert!(!valid("a".repeat(32), 0, 1));
        assert!(!valid("a".repeat(32), i32::MAX, 1));
    }

    #[test]
    fn sync_home_settings_rejects_bad_actions_and_invalid_snapshots() {
        let mut request = HomeSettingsRequest {
            request_id: 1,
            node_id: "home".into(),
            revision: 1,
            action: Some(Action::Store(HomeSecretWrite {
                name: "A".into(),
                replace: false,
                sealed_value: vec![0; FIXED_BYTES + 2],
            })),
        };
        assert!(request.validate().is_ok());
        request.revision = 0;
        assert!(request.validate().is_err());
        request.action = Some(Action::Inspect(true));
        assert!(request.validate().is_ok());
        request.revision = 2;
        for action in [
            Action::Remove("bad".into()),
            Action::Inspect(false),
            Action::Streaming(HomeStreamingOptions::default()),
            Action::Store(HomeSecretWrite {
                name: "A".into(),
                replace: true,
                sealed_value: vec![0; MAX_HOME_SECRET_VALUE_BYTES + 100],
            }),
        ] {
            request.action = Some(action);
            assert!(request.validate().is_err());
        }
        let snapshot = HomeSettingsSnapshot {
            agents: Some(HomeAgentOptions::default()),
            streaming: Some(HomeStreamingOptions {
                max_fps: 30,
                jpeg_only: false,
            }),
            public_key: vec![1; 32],
            revision: 1,
            secrets: vec![HomeSecretStatus {
                name: "KEY".into(),
                present: true,
            }],
            linux: true,
            tests: None,
            test_results: Vec::new(),
            app_review: Vec::new(),
            browser_routes: None,
        };
        let mut reply = HomeSettingsReply {
            request_id: 1,
            outcome: Outcome::Ok as i32,
            snapshot: Some(snapshot.clone()),
        };
        assert!(reply.validate().is_ok());
        let tests = reply
            .snapshot
            .as_mut()
            .expect("snapshot")
            .tests
            .insert(crate::HomeTestConnections {
                version: HOME_TEST_CONNECTIONS_VERSION,
                web_remembered: true,
                ..Default::default()
            });
        assert!(!tests.can_remember);
        assert!(reply.validate().is_err());
        reply
            .snapshot
            .as_mut()
            .expect("snapshot")
            .tests
            .as_mut()
            .expect("tests")
            .can_remember = true;
        assert!(reply.validate().is_ok());
        reply.outcome = Outcome::Busy as i32;
        assert!(reply.validate().is_err());
        reply.outcome = Outcome::Ok as i32;
        reply
            .snapshot
            .as_mut()
            .expect("snapshot")
            .secrets
            .extend(snapshot.secrets);
        assert!(reply.validate().is_err());
    }

    #[test]
    fn sync_home_settings_browser_routes_reject_bad_names_duplicates_and_proxies() {
        use crate::{HomeBrowserRoute, HomeBrowserRoutes};
        let route = |name: &str, proxy: &str| HomeBrowserRoute {
            name: name.into(),
            proxy: proxy.into(),
        };
        let mut request = HomeSettingsRequest {
            request_id: 1,
            node_id: "home".into(),
            revision: 1,
            action: Some(Action::BrowserRoutes(HomeBrowserRoutes {
                routes: vec![route("fintermac", "socks5://127.0.0.1:1080")],
                default_route: Some("fintermac".into()),
            })),
        };
        assert!(request.validate().is_ok());
        for routes in [
            vec![route("direct", "socks5://127.0.0.1:1080")],
            vec![route("Upper", "socks5://127.0.0.1:1080")],
            vec![
                route("two", "https://127.0.0.1:18443"),
                route("two", "http://127.0.0.1:8080"),
            ],
            vec![route("bad", "127.0.0.1:1080")],
            vec![route("bad", "socks5://127.0.0.1:1080\n")],
            (0..=MAX_HOME_BROWSER_ROUTES)
                .map(|index| route(&format!("r{index}"), "socks5://127.0.0.1:1080"))
                .collect(),
        ] {
            request.action = Some(Action::BrowserRoutes(HomeBrowserRoutes {
                routes,
                default_route: None,
            }));
            assert!(request.validate().is_err());
        }
        for name in ["", "removed", "http://proxy.test:8080", &"x".repeat(65)] {
            request.action = Some(Action::BrowserRoutes(HomeBrowserRoutes {
                default_route: Some(name.into()),
                ..Default::default()
            }));
            assert!(request.validate().is_err(), "{name}");
        }
        for default_route in [Some("direct".into()), None] {
            request.action = Some(Action::BrowserRoutes(HomeBrowserRoutes {
                routes: vec![],
                default_route,
            }));
            assert!(request.validate().is_ok());
        }
        request.revision = 0;
        assert!(request.validate().is_err());
    }
}
