//! `horizon home join` against an in-process home (`SYNC-47`).

use std::path::PathBuf;
use std::time::Duration;

use horizon_core::sync::{SyncDeviceRole, SyncHomeService, SyncMode, SyncRole};
use horizon_core::{Config, HorizonHome, SessionStore};

use super::{parse_home, private_home, start_test_home_service};
use crate::home_cli::HomeCommand;
use crate::home_cli::join::{JoinArgs, execute_join};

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
