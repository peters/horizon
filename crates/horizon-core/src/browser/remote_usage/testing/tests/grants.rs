use super::super::*;
use super::{RemoteAdapterKind, snapshot, workbench};
use crate::remote_browser_credential::test_access::{
    TEST_PROFILE, TestAccount, TestConnectionError, TestConnections, TestScope, prepare_test_profile,
};
use zeroize::Zeroizing;

fn account(user: &[u8], key: &[u8]) -> TestAccount {
    TestAccount::new(Zeroizing::new(user.to_vec()), Zeroizing::new(key.to_vec())).expect("pair")
}

#[test]
fn separate_session_accounts_feed_the_two_products_and_can_be_withdrawn_alone() {
    let mut credentials = workbench();
    let mut remote = RemoteBrowserConfig::default();
    let before = TestCheck::empty(&remote, &credentials);
    credentials
        .connect_tests(
            &mut remote,
            TestScope::Websites,
            account(b"grant-web-owner", b"synthetic-web-value-57"),
        )
        .expect("web");
    assert!(!before.matches(&remote, &credentials));
    assert!(credentials.app_test_account().is_none());
    credentials
        .connect_tests(
            &mut remote,
            TestScope::Apps,
            account(b"grant-app-owner", b"synthetic-app-value-86"),
        )
        .expect("app");
    let mut web = prepare_web(&remote.providers[TEST_PROFILE], &credentials).expect("profile");
    let mut app = mobile::for_host(&credentials).expect("app pair");
    read_plan(Product::Automate, &mut web, |_, _, header| {
        assert_eq!(header, "Basic Z3JhbnQtd2ViLW93bmVyOnN5bnRoZXRpYy13ZWItdmFsdWUtNTc=");
        Ok(snapshot(0, 1, 0))
    })
    .expect("web answer");
    read_plan(Product::AppAutomate, &mut app, |_, _, header| {
        assert_eq!(header, "Basic Z3JhbnQtYXBwLW93bmVyOnN5bnRoZXRpYy1hcHAtdmFsdWUtODY=");
        Ok(snapshot(1, 1, 0))
    })
    .expect("app answer");
    let state = credentials.test_connections();
    assert!(state.websites && state.apps);
    let public = serde_json::to_string(&remote).expect("config");
    for marker in [
        "grant-web-owner",
        "synthetic-web-value-57",
        "grant-app-owner",
        "synthetic-app-value-86",
    ] {
        assert!(!public.contains(marker));
    }
    assert_eq!(credentials.session_value_count(), 4);
    let managed = &remote.providers[TEST_PROFILE];
    for reference in managed.credential_bindings.keys() {
        assert!(
            credentials
                .set_session_value(TEST_PROFILE, managed, reference, b"other")
                .is_err()
        );
        assert!(credentials.delete(TEST_PROFILE, managed, reference).is_err());
    }
    assert_eq!(credentials.session_value_count(), 4);
    let prior = TestCheck::empty(&remote, &credentials);
    credentials.disconnect_tests(TestScope::Websites);
    assert!(!prior.matches(&remote, &credentials));
    assert!(!credentials.test_connections().websites);
    assert!(credentials.test_connections().apps);
    assert!(prepare_web(&remote.providers[TEST_PROFILE], &credentials).is_err());
    credentials.clear_session();
    assert_eq!(credentials.test_connections(), TestConnections::default());
    assert_eq!(credentials.session_value_count(), 0);
    assert!(remote.providers.contains_key(TEST_PROFILE));
}

#[test]
fn do_not_overwrite_a_profile_or_leak_a_grant_into_a_second_binding() {
    let mut credentials = workbench();
    let mut remote = RemoteBrowserConfig::default();
    prepare_test_profile(&mut remote).expect("fresh");
    let expected = remote.providers[TEST_PROFILE].clone();
    remote.providers.get_mut(TEST_PROFILE).expect("registered").adapter = RemoteAdapterKind::Webdriver;
    assert_eq!(
        credentials.connect_tests(&mut remote, TestScope::Both, account(b"web", b"first")),
        Err(TestConnectionError::Conflict)
    );
    assert_eq!(credentials.session_value_count(), 0);
    assert_eq!(remote.providers[TEST_PROFILE].adapter, RemoteAdapterKind::Webdriver);
    remote.providers.insert(TEST_PROFILE.to_string(), expected.clone());
    credentials
        .connect_tests(&mut remote, TestScope::Both, account(b"web", b"first"))
        .expect("owner");
    remote.providers.insert("another".into(), expected);
    credentials.load_environment_bindings(&remote);
    assert!(!credentials.test_connections().websites);
    assert!(credentials.test_connections().apps);
    assert_eq!(
        credentials.connect_tests(&mut remote, TestScope::Websites, account(b"app", b"second")),
        Err(TestConnectionError::Conflict)
    );
    assert!(prepare_web(&remote.providers["another"], &credentials).is_err());
}

#[test]
fn profile_survives_the_settings_round_trip_and_supports_the_web_catalog() {
    let mut config = crate::Config::default();
    prepare_test_profile(&mut config.browser.remote).expect("profile");
    let saved = config.to_yaml().expect("public settings");
    let mut restored = crate::Config::from_yaml(&saved).expect("restore profile");
    assert_eq!(restored.browser.remote, config.browser.remote);
    let mut credentials = workbench();
    let remote = &mut restored.browser.remote;
    let managed = &remote.providers[TEST_PROFILE];
    browserctl_core::provider_catalog::validate_provider(managed).expect("web devices");
    for reference in managed.credential_bindings.keys() {
        credentials
            .set_session_value(TEST_PROFILE, managed, reference, b"existing")
            .expect("independent value");
    }
    assert_eq!(
        credentials.connect_tests(remote, TestScope::Both, account(b"user", b"key")),
        Err(TestConnectionError::Conflict)
    );
    credentials.disconnect_tests(TestScope::Both);
    assert_eq!(credentials.session_value_count(), 2);
    assert!(prepare_web(&remote.providers[TEST_PROFILE], &credentials).is_ok());
}

#[test]
fn rotation_and_restart_leave_no_account_in_exported_settings() {
    let mut credentials = workbench();
    let mut remote = RemoteBrowserConfig::default();
    credentials
        .connect_tests(&mut remote, TestScope::Both, account(b"one", b"old-value"))
        .expect("connect");
    credentials
        .connect_tests(&mut remote, TestScope::Both, account(b"two", b"new-value"))
        .expect("replace");
    assert!(credentials.take_notices().is_empty());
    let encoded = serde_json::to_string(&remote).expect("config");
    assert!(!encoded.contains("old-value") && !encoded.contains("new-value"));
    let fresh = workbench();
    assert_eq!(fresh.test_connections(), TestConnections::default());
    assert!(prepare_web(&remote.providers[TEST_PROFILE], &fresh).is_err());
    assert!(TestAccount::new(Zeroizing::new(b"bad:user".to_vec()), Zeroizing::new(b"key".to_vec())).is_err());
    assert!(TestAccount::new(Zeroizing::new(b"user".to_vec()), Zeroizing::new(Vec::new())).is_err());
}
