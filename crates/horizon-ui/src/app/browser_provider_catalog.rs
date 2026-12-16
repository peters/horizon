//! UI and public MCP/CLI discovery share one account-bound cache.
//! The claim of a request runs on the coordination worker, and so does its
//! result, so a slow disk never stalls a frame.
use super::{HorizonApp, browser_requests::actor_panel};
use horizon_core::browser::{
    manifest::{
        self,
        provider_usage::{UsageRequest, UsageResult},
    },
    remote_catalog::{self, CatalogCache},
};
#[derive(Default)]
pub(super) struct CatalogHostState {
    pub(super) cache: CatalogCache,
    pub(super) credential_errors: remote_catalog::CatalogCredentialErrors,
    pub(super) pending: Vec<UsageRequest>,
}
impl HorizonApp {
    pub(super) fn poll_provider_catalog(&mut self) -> bool {
        let requests = std::mem::take(&mut self.browser_create_host.catalog.pending);
        self.browser_create_host.catalog.cache.poll();
        let mut changed = false;
        for request in requests {
            if request.catalog.is_none() {
                continue;
            }
            let Some(result) = self.provider_catalog_result(&request) else {
                self.browser_create_host.catalog.pending.push(request);
                continue;
            };
            self.publish_host_usage_result(result, request.deadline_at_millis);
            changed = true;
        }
        changed
    }
    fn provider_catalog_result(&mut self, request: &UsageRequest) -> Option<UsageResult> {
        let query = request.catalog.as_ref()?;
        let mut result = request.result(Vec::new(), None);
        if request.host_instance != manifest::host_instance() || actor_panel(&self.board, &request.actor).is_none() {
            result.error = Some("provider_catalog_unavailable".into());
        } else if manifest::now_millis() >= request.deadline_at_millis.saturating_sub(1000) {
            result.error = Some("provider_catalog_timed_out".into());
        } else if self.named_secrets.test_access_pending(&self.remote_browser_credentials) {
            return None;
        } else if let Some(profile) = self.template_config.browser.remote.providers.get(&query.provider) {
            let cache = &mut self.browser_create_host.catalog.cache;
            let details = &mut self.browser_create_host.catalog.credential_errors;
            remote_catalog::refresh_with_details(
                cache,
                details,
                &query.provider,
                profile,
                &self.remote_browser_credentials,
            );
            match cache.page(profile, query) {
                Ok(Some(page)) => result.catalog = Some(page),
                Ok(None) => {
                    return None;
                }
                Err(error) => {
                    result.error = Some(remote_catalog::format_error(
                        &query.provider,
                        profile,
                        &self.remote_browser_credentials,
                        &self.template_config.browser.remote,
                        details,
                        error,
                    ));
                }
            }
        } else {
            result.error = Some("provider_unknown".into());
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::{Board, PanelKind, PanelState, RuntimeState, WorkspaceState};
    fn app_with_agent() -> (tempfile::TempDir, HorizonApp) {
        let (temp, mut app) = crate::app::test_support::test_app();
        app.board = Board::from_runtime_state(&RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "fixture".into(),
                panels: vec![PanelState {
                    local_id: "agent".into(),
                    kind: PanelKind::Codex,
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
        (temp, app)
    }

    #[test]
    fn authenticated_minimum_deadline_times_out_before_provider_lookup() {
        let (_temp, mut app) = app_with_agent();
        let request: UsageRequest = serde_json::from_value(serde_json::json!({
            "request_id":"expired", "actor":"horizon:agent",
            "host_instance":manifest::host_instance(), "deadline_at_millis":i64::MIN,
            "catalog":{"provider":"fixture"}, "claimed":true
        }))
        .unwrap();
        assert!(actor_panel(&app.board, &request.actor).is_some());
        let result = app.provider_catalog_result(&request).unwrap();
        assert_eq!(result.error.as_deref(), Some("provider_catalog_timed_out"));
        assert!(result.catalog.is_none());
    }

    #[test]
    fn public_requests_share_a_blocked_credential_read_then_report_its_stall() {
        use horizon_core::browser::provider_catalog::CatalogStage;
        let (_temp, mut app) = app_with_agent();
        let profile: horizon_core::browser::remote::RemoteProviderProfile = serde_json::from_str(
            r#"{"adapter":"browserstack","endpoint":"https://hub-cloud.browserstack.com/wd/hub"}"#,
        )
        .unwrap();
        app.template_config
            .browser
            .remote
            .providers
            .insert("account".into(), profile.clone());
        let cache = &mut app.browser_create_host.catalog.cache;
        cache.invalidate_credentials(app.remote_browser_credentials.generation());
        let (release, resume) = std::sync::mpsc::channel::<()>();
        cache.start("account", &profile, move |_| {
            let _ = resume.recv();
            Err(horizon_core::browser::remote_catalog::CatalogError::Credentials)
        });
        let request: UsageRequest = serde_json::from_value(serde_json::json!({
            "request_id":"pending", "actor":"horizon:agent",
            "host_instance":manifest::host_instance(), "deadline_at_millis":i64::MAX,
            "catalog":{"provider":"account"}, "claimed":true
        }))
        .unwrap();
        for _ in 0..5 {
            assert!(
                app.provider_catalog_result(&request).is_none(),
                "request waits for the shared read"
            );
        }
        let cache = &mut app.browser_create_host.catalog.cache;
        assert_eq!(cache.stage("account"), Some(CatalogStage::Credentials));
        cache.advance_clock(std::time::Duration::from_secs(10));
        let result = app.provider_catalog_result(&request).unwrap();
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("provider_catalog_credentials_timed_out:")),
            "{result:?}"
        );
        assert!(result.catalog.is_none());
        assert_eq!(
            app.browser_create_host.catalog.cache.stage("account"),
            Some(CatalogStage::Credentials),
            "no replacement starts before the retry interval"
        );
        release.send(()).unwrap();
    }

    #[test]
    fn catalog_credential_failure_names_lookup_location_and_connected_web_profile() {
        use horizon_core::remote_browser_credential::test_access::{TEST_PROFILE, TestAccount, TestScope};
        use zeroize::Zeroizing;

        let (_temp, mut app) = app_with_agent();
        let profile: horizon_core::browser::remote::RemoteProviderProfile = serde_json::from_str(
            r#"{"adapter":"browserstack","endpoint":"https://hub-cloud.browserstack.com/wd/hub",
                "authentication":{"kind":"basic","username_ref":"user","password_ref":"key"},
                "credential_bindings":{
                    "user":{"store":"environment","slot":"BS_MISSING_USER"},
                    "key":{"store":"environment","slot":"BS_MISSING_KEY"}
                }}"#,
        )
        .expect("profile");
        app.template_config
            .browser
            .remote
            .providers
            .insert("browserstack".into(), profile);
        let pair = TestAccount::new(
            Zeroizing::new(b"synthetic-user".to_vec()),
            Zeroizing::new(b"synthetic-key".to_vec()),
        )
        .expect("pair");
        app.remote_browser_credentials
            .connect_tests(&mut app.template_config.browser.remote, TestScope::Websites, pair)
            .expect("live grant");
        let request: UsageRequest = serde_json::from_value(serde_json::json!({
            "request_id":"missing-env", "actor":"horizon:agent",
            "host_instance":manifest::host_instance(), "deadline_at_millis":i64::MAX,
            "catalog":{"provider":"browserstack","search":"iPhone"}, "claimed":true
        }))
        .expect("request");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let result = loop {
            app.browser_create_host.catalog.cache.poll();
            if let Some(result) = app.provider_catalog_result(&request) {
                break result;
            }
            assert!(std::time::Instant::now() < deadline, "catalog lookup did not settle");
            std::thread::yield_now();
        };
        let error = result.error.as_deref().expect("credential error");
        assert!(error.starts_with("provider_catalog_credentials:"), "{error}");
        assert!(error.contains("environment variable `BS_MISSING_USER`"), "{error}");
        assert!(error.contains("credential is missing"), "{error}");
        assert!(
            error.contains(&format!(
                "BrowserStack Automate is connected on provider `{TEST_PROFILE}`"
            )),
            "{error}"
        );
        assert!(!error.contains("synthetic-"), "{error}");
    }

    #[test]
    fn live_grant_invalidates_cached_managed_profile_credential_error() {
        use horizon_core::remote_browser_credential::test_access::{
            TEST_PROFILE, TestAccount, TestScope, prepare_test_profile,
        };
        use zeroize::Zeroizing;

        let (_temp, mut app) = app_with_agent();
        prepare_test_profile(&mut app.template_config.browser.remote).expect("managed profile");
        assert!(
            !app.remote_browser_credentials
                .test_connections_for(&app.template_config.browser.remote)
                .websites
        );
        let request: UsageRequest = serde_json::from_value(serde_json::json!({
            "request_id":"managed-before-grant", "actor":"horizon:agent",
            "host_instance":manifest::host_instance(), "deadline_at_millis":i64::MAX,
            "catalog":{"provider":TEST_PROFILE,"search":"iPhone"}, "claimed":true
        }))
        .expect("request");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let before = loop {
            app.browser_create_host.catalog.cache.poll();
            if let Some(result) = app.provider_catalog_result(&request) {
                break result;
            }
            assert!(std::time::Instant::now() < deadline, "catalog lookup did not settle");
            std::thread::yield_now();
        };
        let error = before.error.as_deref().expect("missing session error");
        assert!(error.starts_with("provider_catalog_credentials:"), "{error}");
        assert!(error.contains("Horizon host session store"), "{error}");
        assert!(error.contains("credential is missing"), "{error}");

        let pair = TestAccount::new(
            Zeroizing::new(b"synthetic-user".to_vec()),
            Zeroizing::new(b"synthetic-key".to_vec()),
        )
        .expect("pair");
        app.remote_browser_credentials
            .connect_tests(&mut app.template_config.browser.remote, TestScope::Websites, pair)
            .expect("live grant");
        assert!(
            app.remote_browser_credentials
                .test_connections_for(&app.template_config.browser.remote)
                .websites
        );
        let managed = &app.template_config.browser.remote.providers[TEST_PROFILE];
        app.browser_create_host
            .catalog
            .cache
            .invalidate_credentials(app.remote_browser_credentials.generation());
        assert!(
            app.browser_create_host
                .catalog
                .cache
                .needs_refresh(TEST_PROFILE, managed),
            "a live grant must clear any earlier cached credential error"
        );
    }

    #[test]
    fn startup_catalog_waits_for_restore_but_keeps_its_deadline() {
        use horizon_core::remote_browser_credential::test_access::{TEST_PROFILE, prepare_test_profile};

        let (_temp, mut app) = app_with_agent();
        let remote = &mut app.template_config.browser.remote;
        prepare_test_profile(remote).expect("managed profile");
        let profile = remote.providers[TEST_PROFILE].clone();
        app.named_secrets
            .restore_test_access(app.template_config.sync.effective_node_id());
        assert!(app.named_secrets.is_busy());
        assert_eq!(app.remote_browser_credentials.generation(), 0);
        let request: UsageRequest = serde_json::from_value(serde_json::json!({
            "request_id":"startup", "actor":"horizon:agent",
            "host_instance":manifest::host_instance(), "deadline_at_millis":i64::MAX,
            "catalog":{"provider":TEST_PROFILE}, "claimed":true
        }))
        .expect("request");

        assert!(app.provider_catalog_result(&request).is_none());
        assert!(
            app.browser_create_host
                .catalog
                .cache
                .needs_refresh(TEST_PROFILE, &profile),
            "an asynchronous credential lookup must not even start"
        );
        let mut expired = request.clone();
        expired.deadline_at_millis = manifest::now_millis();
        let timeout = app.provider_catalog_result(&expired).expect("timeout");
        assert_eq!(timeout.error.as_deref(), Some("provider_catalog_timed_out"));
        assert!(timeout.catalog.is_none());

        assert!(app.named_secrets.wait_until_idle(std::time::Duration::from_secs(5)));
        assert!(app.provider_catalog_result(&request).is_none());
        assert!(
            app.browser_create_host
                .catalog
                .cache
                .needs_refresh(TEST_PROFILE, &profile),
            "the vault reply still needs application"
        );
        app.apply_settings_io();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let result = loop {
            app.browser_create_host.catalog.cache.poll();
            if let Some(result) = app.provider_catalog_result(&request) {
                break result;
            }
            assert!(std::time::Instant::now() < deadline, "empty restore did not settle");
            std::thread::yield_now();
        };
        let error = result.error.as_deref().expect("no grant in an empty home");
        assert!(error.starts_with("provider_catalog_credentials:"), "{error}");
        assert!(error.contains("Horizon host session store"), "{error}");
    }
}
