//! `horizon home join` against an in-process home (`SYNC-47`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use horizon_core::sync::{SyncBoardSummary, SyncDeviceRole, SyncHomeService, SyncMode, SyncNodeSummary, SyncRole};
use horizon_core::{Config, HorizonHome, SessionStore};
use horizon_hub::{HubConfig, start_hub};
use horizon_netsim::{LinkProxy, NetworkProfile, ProfileName, ProxyConfig};

use super::{parse_home, private_home, start_test_home_service};
use crate::home_cli::HomeCommand;
use crate::home_cli::join::{JoinArgs, execute_join, save_late_name};

fn join_args(raw: &[&str]) -> JoinArgs {
    match parse_home(raw) {
        Ok((HomeCommand::Join(args), _)) => args,
        other => panic!("expected a join command, got {other:?}"),
    }
}

fn loopback_authority(service: &SyncHomeService) -> String {
    let url = service.loopback_ws_url();
    let rest = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest).to_owned()
}

fn away_device(temp: &tempfile::TempDir) -> (HorizonHome, PathBuf) {
    let home = private_home(temp);
    let config_path = home.root().join("config.yaml");
    (home, config_path)
}

/// A link where an answer takes 400 ms, which is more than the name probe waits.
fn weak_link(target: SocketAddr) -> LinkProxy {
    let profile = NetworkProfile {
        delay_ms: 200,
        ..ProfileName::Clean.profile()
    };
    LinkProxy::start(ProxyConfig::for_target(target, profile)).expect("weak link")
}

fn rename_saved_home(config_path: &Path, name: &str) {
    let mut config = Config::load(Some(config_path)).expect("saved settings");
    config.sync.active_home_mut().expect("active home").name = name.into();
    Config::save(config_path, &config).expect("save settings");
}

fn saved_home_name(config_path: &Path) -> String {
    let saved = Config::load(Some(config_path)).expect("saved settings");
    saved.sync.active_home().expect("active home").name.clone()
}

#[test]
fn join_over_a_weak_link_saves_the_name_that_the_home_board_gives() {
    let home_temp = tempfile::tempdir().expect("tempdir");
    let service = start_test_home_service(&private_home(&home_temp));
    let (authority, code) = {
        let svc = service.lock().expect("home service");
        let code = svc.create_code(SyncDeviceRole::Full).expect("code");
        (loopback_authority(&svc), code.code().to_owned())
    };
    let link = weak_link(authority.parse().expect("home address"));
    let away_temp = tempfile::tempdir().expect("tempdir");
    let (away, config_path) = away_device(&away_temp);

    let address = link.local_addr().to_string();
    let args = join_args(&["join", "--home", &address, "--code", &code]);
    execute_join(&away, &config_path, &args).expect("join");
    assert_eq!(saved_home_name(&config_path), "cloud-node");

    // A second pairing over the same link keeps the name that a person chose.
    rename_saved_home(&config_path, "My desk");
    let svc = service.lock().expect("home service");
    let code = svc.create_code(SyncDeviceRole::Full).expect("second code");
    drop(svc);
    let args = join_args(&["join", "--home", &address, "--code", code.code(), "--replace"]);
    execute_join(&away, &config_path, &args).expect("second join");
    assert_eq!(saved_home_name(&config_path), "My desk");
    service.lock().expect("home service").stop(Duration::from_secs(2));
}

#[test]
fn join_keeps_the_address_when_the_home_never_gives_a_name() {
    let hub_temp = tempfile::tempdir().expect("tempdir");
    let any_port = SocketAddr::from(([127, 0, 0, 1], 0));
    // A hub without a home node accepts the device, but its board names no home.
    let hub = start_hub(&HubConfig::new(any_port, hub_temp.path().join("hub.sqlite"))).expect("hub");
    let code = hub
        .create_pairing_code(SyncDeviceRole::Full, "", 60_000, false)
        .expect("code");
    let link = weak_link(hub.local_addr());
    let away_temp = tempfile::tempdir().expect("tempdir");
    let (away, config_path) = away_device(&away_temp);

    let address = link.local_addr().to_string();
    let args = join_args(&["join", "--home", &address, "--code", &code.pairing_code]);
    execute_join(&away, &config_path, &args).expect("the pairing is complete without a name");

    assert_eq!(saved_home_name(&config_path), "127.0.0.1");
}

#[test]
fn a_late_name_changes_neither_a_chosen_name_nor_the_settings_of_an_open_window() {
    let hub_temp = tempfile::tempdir().expect("tempdir");
    let any_port = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&HubConfig::new(any_port, hub_temp.path().join("hub.sqlite"))).expect("hub");
    let code = hub
        .create_pairing_code(SyncDeviceRole::Full, "", 60_000, false)
        .expect("code");
    let away_temp = tempfile::tempdir().expect("tempdir");
    let (away, config_path) = away_device(&away_temp);
    let address = hub.local_addr().to_string();
    let args = join_args(&["join", "--home", &address, "--code", &code.pairing_code]);
    execute_join(&away, &config_path, &args).expect("join");
    let saved = Config::load(Some(&config_path)).expect("saved settings");
    let home_id = saved.sync.active_home().expect("active home").id.clone();
    let node = SyncNodeSummary {
        node_id: "garden".into(),
        display_name: "Garden".into(),
        ..Default::default()
    };
    let board = SyncBoardSummary {
        nodes: vec![node],
        ..Default::default()
    };

    rename_saved_home(&config_path, "My desk");
    save_late_name(&away, &config_path, &home_id, &board);
    assert_eq!(saved_home_name(&config_path), "My desk");

    rename_saved_home(&config_path, "127.0.0.1");
    let store = SessionStore::new(away.clone(), config_path.clone());
    let session = store.create_new_session(&Config::default()).expect("session");
    store.acquire_lease(&session.session_id).expect("lease");
    save_late_name(&away, &config_path, &home_id, &board);
    assert_eq!(saved_home_name(&config_path), "127.0.0.1");

    store.release_lease(&session.session_id).expect("release");
    save_late_name(&away, &config_path, &home_id, &board);
    assert_eq!(saved_home_name(&config_path), "Garden");
}

#[test]
fn join_pairs_saves_settings_and_token_and_refuses_a_second_pair() {
    let home_temp = tempfile::tempdir().expect("tempdir");
    let service = start_test_home_service(&private_home(&home_temp));
    let (authority, code) = {
        let svc = service.lock().expect("home service");
        let code = svc.create_code(SyncDeviceRole::ViewAndApprove).expect("code");
        (loopback_authority(&svc), code.code().to_owned())
    };
    let away_temp = tempfile::tempdir().expect("tempdir");
    let (away, config_path) = away_device(&away_temp);
    let link = format!("horizon://pair?home={authority}&code={code}");

    execute_join(&away, &config_path, &join_args(&["join", &link, "--name", "ci-laptop"])).expect("join");

    let saved = Config::load(Some(&config_path)).expect("saved settings");
    let active = saved.sync.active_home().expect("active home").clone();
    assert!(saved.sync.enabled);
    assert_eq!(saved.sync.mode, SyncMode::Away);
    assert_eq!(saved.sync.display_name, "ci-laptop");
    assert_eq!(active.role, SyncRole::from_device_role(SyncDeviceRole::ViewAndApprove));
    assert!(
        Config::read_home_sync_token(away.root(), &active.id)
            .expect("read token")
            .is_some()
    );
    let devices = service.lock().expect("home service").devices().expect("devices");
    assert!(devices.iter().any(|device| device.display_name == "ci-laptop"));

    let again = execute_join(&away, &config_path, &join_args(&["join", &link])).expect_err("already paired");
    assert!(again.contains("already paired"), "{again}");
    service.lock().expect("home service").stop(Duration::from_secs(2));
}

#[test]
fn join_reports_a_refused_code_and_saves_nothing() {
    let home_temp = tempfile::tempdir().expect("tempdir");
    let service = start_test_home_service(&private_home(&home_temp));
    let authority = loopback_authority(&service.lock().expect("home service"));
    let away_temp = tempfile::tempdir().expect("tempdir");
    let (away, config_path) = away_device(&away_temp);

    let args = join_args(&["join", "--home", &authority, "--code", "ABCD-EFGH"]);
    let err = execute_join(&away, &config_path, &args).expect_err("refused code");
    assert!(err.contains("This code does not work"), "{err}");
    assert!(
        !horizon_core::config_store::ConfigStore::resolve(&config_path)
            .path()
            .exists()
    );
    service.lock().expect("home service").stop(Duration::from_secs(2));
}

#[test]
fn join_refuses_while_a_window_holds_the_settings() {
    let away_temp = tempfile::tempdir().expect("tempdir");
    let (away, config_path) = away_device(&away_temp);
    let store = SessionStore::new(away.clone(), config_path.clone());
    let session = store.create_new_session(&Config::default()).expect("session");
    store.acquire_lease(&session.session_id).expect("lease");

    let args = join_args(&["join", "--home", "127.0.0.1:9", "--code", "ABCD-EFGH"]);
    let err = execute_join(&away, &config_path, &args).expect_err("live window");
    assert!(err.contains("Close Horizon"), "{err}");
}
