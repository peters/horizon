//! Integration test exercising the compiled `horizon home` CLI binary without a display server.
#![cfg(unix)]
#![forbid(unsafe_code)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run_horizon_cli_in(cwd: &Path, user_home: &Path, horizon_home: &Path, service_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_horizon"))
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", user_home)
        .env("HORIZON_HOME", horizon_home)
        .env("HORIZON_HOME_SERVICE_DIR", service_dir)
        .env("HORIZON_AGENT_INTEGRATIONS", "off")
        .stdin(Stdio::null())
        .output()
        .expect("spawn horizon cli")
}

fn run_horizon_cli(user_home: &Path, horizon_home: &Path, service_dir: &Path, args: &[&str]) -> Output {
    run_horizon_cli_in(user_home, user_home, horizon_home, service_dir, args)
}

#[test]
fn horizon_home_cli_binary_starts_detached_daemon_issues_codes_lists_devices_and_stops() {
    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user-home");
    let horizon_home = user_home.join(".horizon");
    let service_dir = temp.path().join("service-units");
    std::fs::create_dir_all(&horizon_home).expect("create horizon_home");
    std::fs::set_permissions(&horizon_home, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    std::fs::create_dir_all(&service_dir).expect("create service_dir");

    let not_running = run_horizon_cli(&user_home, &horizon_home, &service_dir, &["home", "devices"]);
    assert!(!not_running.status.success());
    assert!(
        String::from_utf8_lossy(&not_running.stderr).contains("Horizon home is not running"),
        "stderr: {}",
        String::from_utf8_lossy(&not_running.stderr)
    );

    let started = run_horizon_cli(
        &user_home,
        &horizon_home,
        &service_dir,
        &["home", "--no-service", "--port", "0"],
    );
    assert!(
        started.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    let start_stdout = String::from_utf8_lossy(&started.stdout);
    assert!(start_stdout.contains("Horizon home is running on "), "{start_stdout}");
    assert!(start_stdout.contains("  Address  "), "{start_stdout}");
    assert!(
        start_stdout.contains("Full access · single use · 10 min"),
        "{start_stdout}"
    );
    assert!(
        start_stdout.contains("  Link     horizon://pair?home="),
        "{start_stdout}"
    );
    assert!(start_stdout.contains("  Devices  none yet"), "{start_stdout}");

    // Re-running `horizon home` while already running attaches cleanly and prints a fresh code.
    let reattached = run_horizon_cli(
        &user_home,
        &horizon_home,
        &service_dir,
        &["home", "--no-service", "--port", "0"],
    );
    assert!(reattached.status.success());
    assert!(String::from_utf8_lossy(&reattached.stdout).contains("Horizon home is running on "));

    let va_out = run_horizon_cli(
        &user_home,
        &horizon_home,
        &service_dir,
        &["home", "code", "--view-and-approve"],
    );
    assert!(va_out.status.success());
    let va_stdout = String::from_utf8_lossy(&va_out.stdout);
    assert!(
        va_stdout.contains("View & approve · single use · 10 min"),
        "{va_stdout}"
    );
    assert!(va_stdout.contains("horizon://pair?home="), "{va_stdout}");

    let dev_out = run_horizon_cli(&user_home, &horizon_home, &service_dir, &["home", "devices"]);
    assert!(dev_out.status.success());
    assert!(String::from_utf8_lossy(&dev_out.stdout).contains("none yet"));

    let missing_revoke = run_horizon_cli(
        &user_home,
        &horizon_home,
        &service_dir,
        &["home", "revoke", "nonexistent-device"],
    );
    assert!(!missing_revoke.status.success());
    assert!(String::from_utf8_lossy(&missing_revoke.stderr).contains("no paired device matches"));

    let stop_out = run_horizon_cli(&user_home, &horizon_home, &service_dir, &["home", "stop"]);
    assert!(
        stop_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&stop_out.stderr)
    );
    assert!(String::from_utf8_lossy(&stop_out.stdout).contains("Stopped Horizon home."));

    let after_stop = run_horizon_cli(&user_home, &horizon_home, &service_dir, &["home", "stop"]);
    assert!(!after_stop.status.success());
}

#[test]
fn horizon_home_cli_accepts_relative_config_without_no_service() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_dir = temp.path().join("workdir");
    let user_home = temp.path().join("user-home");
    let horizon_home = user_home.join(".horizon");
    let service_dir = temp.path().join("service-units");
    std::fs::create_dir_all(&work_dir).expect("create work_dir");
    std::fs::create_dir_all(&horizon_home).expect("create horizon_home");
    std::fs::set_permissions(&horizon_home, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    std::fs::create_dir_all(&service_dir).expect("create service_dir");

    // Exercise `horizon --config my-settings.sqlite home` WITHOUT `--no-service` and with a empty
    // PATH for service managers so systemd/launchd activation deterministically writes the unit
    // file into `service_dir` and falls back to the detached background process.
    let started = Command::new(env!("CARGO_BIN_EXE_horizon"))
        .args(["--config", "my-settings.sqlite", "home", "--port", "0"])
        .current_dir(&work_dir)
        .env_clear()
        .env("PATH", "/nonexistent-bin")
        .env("HOME", &user_home)
        .env("HORIZON_HOME", &horizon_home)
        .env("HORIZON_HOME_SERVICE_DIR", &service_dir)
        .env("HORIZON_AGENT_INTEGRATIONS", "off")
        .stdin(Stdio::null())
        .output()
        .expect("spawn horizon with relative --config");
    assert!(
        started.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    assert!(String::from_utf8_lossy(&started.stdout).contains("Horizon home is running on "));

    let expected_abs = work_dir.join("my-settings.sqlite");
    #[cfg(target_os = "linux")]
    {
        let unit = std::fs::read_to_string(service_dir.join("horizon-home.service")).expect("read unit");
        assert!(unit.contains(&expected_abs.display().to_string()), "{unit}");
    }
    #[cfg(target_os = "macos")]
    {
        let plist = std::fs::read_to_string(service_dir.join("io.horizon.home.plist")).expect("read plist");
        assert!(plist.contains(&expected_abs.display().to_string()), "{plist}");
    }

    let stop_out = run_horizon_cli_in(&work_dir, &user_home, &horizon_home, &service_dir, &["home", "stop"]);
    assert!(
        stop_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&stop_out.stderr)
    );
}
