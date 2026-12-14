mod grants;

use super::*;
use crate::remote_browser_credential::FakeCredentialStore;
use browserctl_core::remote::{ControlEndpoint, RemoteAdapterKind};

fn workbench() -> CredentialWorkbench {
    CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))))
}

fn snapshot(running: u64, allowed: u64, queued: u64) -> ProviderUsage {
    ProviderUsage {
        running,
        allowed,
        queued,
    }
}

#[test]
fn check_uses_only_eligible_profiles_and_does_not_infer_mobile_access() {
    let credentials = workbench();
    let mut config = RemoteBrowserConfig::default();
    let mut generic = mobile::prepare_pair(b"user", b"key").expect("profile").profile;
    generic.adapter = RemoteAdapterKind::Webdriver;
    config.providers.insert("other".into(), generic);
    let mut check = TestCheck::with_app(&config, &credentials, Err(Access::NotConnected));
    assert!(check.poll());
    assert_eq!(check.rows().len(), 2);
    assert!(check.rows().iter().all(|row| row.access == Access::NotConnected));
    for name in ["work", "personal"] {
        let profile = mobile::prepare_pair(b"ignored", b"ignored").expect("profile").profile;
        config.providers.insert(name.into(), profile);
    }
    let mut check = TestCheck::with_app(&config, &credentials, Err(Access::Locked));
    assert!(check.poll());
    let rows = check.rows();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].profile.as_deref(), Some("personal"));
    assert_eq!(rows[1].profile.as_deref(), Some("work"));
    assert!(rows[..2].iter().all(|row| row.access == Access::CredentialsMissing));
    assert_eq!(rows[2].product, Product::AppAutomate);
    assert_eq!(rows[2].access, Access::Locked);
}

#[test]
fn product_and_account_are_independent_and_only_a_plan_is_requested() {
    let mut web = mobile::prepare_pair(b"web", b"first").expect("web");
    let mut app = mobile::prepare_pair(b"app", b"second").expect("app");
    let web_result = read_plan(Product::Automate, &mut web, |_, url, header| {
        assert_eq!(url, "https://api.browserstack.com/automate/plan.json");
        assert_eq!(header, "Basic d2ViOmZpcnN0");
        Ok(snapshot(1, 3, 0))
    });
    let app_result = read_plan(Product::AppAutomate, &mut app, |_, url, header| {
        assert_eq!(url, "https://api-cloud.browserstack.com/app-automate/plan.json");
        assert_eq!(header, "Basic YXBwOnNlY29uZA==");
        Err(UsageError::AccessDenied)
    });
    assert_eq!(web_result, Ok(snapshot(1, 3, 0)));
    assert_eq!(app_result, Err(Access::Denied));
}

#[test]
fn untrusted_origins_and_generic_profiles_cannot_delegate_to_a_plan_api() {
    let credentials = workbench();
    let mut source = mobile::prepare_pair(b"user", b"test").expect("pair");
    source.profile.endpoint = ControlEndpoint::parse("https://grid.example.com/").expect("origin");
    assert!(matches!(
        prepare_web(&source.profile, &credentials),
        Err(Access::Unsupported)
    ));
    assert_eq!(
        read_plan(Product::AppAutomate, &mut source, |_, _, _| panic!("unexpected fetch")),
        Err(Access::Unsupported)
    );
    let mut generic = mobile::prepare_pair(b"user", b"test").expect("pair");
    generic.profile.adapter = RemoteAdapterKind::Webdriver;
    assert!(matches!(
        prepare_web(&generic.profile, &credentials),
        Err(Access::Unsupported)
    ));
}

#[test]
fn independent_counts_do_not_promise_capacity_on_a_missing_or_malformed_answer() {
    let config = RemoteBrowserConfig::default();
    let credentials = workbench();
    let mut check = TestCheck::empty(&config, &credentials);
    check.add(Product::Automate, Some("web".into()), 1, Err(Access::NotConnected));
    check.add(Product::AppAutomate, None, 0, Err(Access::NotConnected));
    assert!(check.poll());
    let row = &mut check.rows[1];
    for (sample, expected) in [
        (snapshot(1, 2, 0), Access::Available),
        (snapshot(1, 2, 1), Access::Busy),
        (snapshot(3, 2, 0), Access::Busy),
        (snapshot(2, 2, 0), Access::Busy),
        (snapshot(0, 0, 0), Access::NoCapacity),
    ] {
        row.finish(Ok(sample));
        assert_eq!(row.access, expected);
        assert!(row.capacity.is_some());
        assert!(!row.next_step().is_empty());
    }
    for (failure, state) in [
        (UsageError::InvalidResponse, Access::Unknown),
        (UsageError::Unavailable, Access::Unknown),
        (UsageError::AccessDenied, Access::Denied),
        (UsageError::Credentials, Access::CredentialsMissing),
    ] {
        row.finish(Err(failure.into()));
        assert_eq!(row.access, state);
        assert_eq!(row.capacity, None);
    }
    assert_eq!(check.rows[0].access, Access::NotConnected);
}

#[test]
fn sync_home_settings_plan_pending_uses_the_remaining_call_budget() {
    let mut check = TestCheck::empty(&RemoteBrowserConfig::default(), &workbench());
    check.add(Product::Automate, Some("web".into()), 1, Err(Access::Locked));
    check.add(Product::AppAutomate, None, 0, Err(Access::Unknown));
    let (_sender, receiver) = mpsc::sync_channel(1);
    check.pending.push((1, receiver));
    assert!(!check.ready_for_home(std::time::Duration::from_secs(3)));
    assert!(check.ready_for_home(std::time::Duration::from_secs(2)));
    assert_eq!(check.rows[0].access, Access::Locked);
    assert_eq!(check.rows[1].access, Access::Unknown);
}

#[test]
fn a_locked_store_and_a_stalled_lookup_leave_the_other_account_intact() {
    let config = RemoteBrowserConfig::default();
    let credentials = workbench();
    let mut check = TestCheck::empty(&config, &credentials);
    check.add(
        Product::Automate,
        Some("web".into()),
        1,
        Err(RemoteCredentialError::Locked.into()),
    );
    check.add(Product::AppAutomate, None, 0, Err(Access::Unknown));
    let (_sender, receiver) = mpsc::sync_channel(1);
    check.pending.push((1, receiver));
    assert!(!check.poll());
    check.started -= REQUEST_TIMEOUT;
    assert!(check.poll());
    assert_eq!(check.rows[0].access, Access::Locked);
    assert_eq!(check.rows[1].access, Access::Unknown);
    assert_eq!(
        Access::from(RemoteCredentialError::StoreUnavailable),
        Access::StoreUnavailable
    );
    let json = serde_json::to_string(&check.rows).expect("report");
    for forbidden in [
        "Basic ",
        "BROWSERSTACK",
        "username",
        "password",
        "https:",
        "Authorization",
    ] {
        assert!(!json.contains(forbidden));
    }
}

#[test]
fn a_different_profile_or_credential_revision_invalidates_previous_results() {
    let mut credentials = workbench();
    let mut config = RemoteBrowserConfig::default();
    let check = TestCheck::empty(&config, &credentials);
    assert!(check.matches(&config, &credentials));
    let provider = mobile::prepare_pair(b"user", b"test").expect("pair").profile;
    config.providers.insert("one".into(), provider.clone());
    assert!(!check.matches(&config, &credentials));
    let check = TestCheck::empty(&config, &credentials);
    let reference = provider.authentication.references()[0];
    credentials
        .set_session_value("one", &provider, reference, b"changed")
        .expect("edit");
    assert!(!check.matches(&config, &credentials));
}

#[test]
fn empty_values_and_invalid_basic_names_never_reach_the_provider() {
    assert!(matches!(
        mobile::prepare_pair(b"", b"value"),
        Err(Access::CredentialsMissing)
    ));
    let mut wrong = mobile::prepare_pair(b"name:other", b"example").expect("stored");
    assert_eq!(
        read_plan(Product::AppAutomate, &mut wrong, |_, _, _| panic!("unexpected fetch")),
        Err(Access::CredentialsMissing)
    );
}
