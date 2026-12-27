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
    assert!(
        va_stdout.contains('█') || va_stdout.contains('▀') || va_stdout.contains('▄'),
        "expected terminal QR blocks after pairing link: {va_stdout}"
    );

    let status_out = run_horizon_cli(&user_home, &horizon_home, &service_dir, &["home", "status"]);
    assert!(
        status_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_stdout = String::from_utf8_lossy(&status_out.stdout);
    assert!(status_stdout.contains("Horizon home is running on "), "{status_stdout}");
    assert!(status_stdout.contains("  Listen: "), "{status_stdout}");
    assert!(status_stdout.contains("  Devices: "), "{status_stdout}");
    assert!(status_stdout.contains("  Health: "), "{status_stdout}");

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

fn run_horizon_cli_isolated_service(
    cwd: &Path,
    user_home: &Path,
    horizon_home: &Path,
    service_dir: &Path,
    args: &[&str],
) -> Output {
    Command::new(env!("CARGO_BIN_EXE_horizon"))
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/nonexistent-bin")
        .env("HOME", user_home)
        .env("HORIZON_HOME", horizon_home)
        .env("HORIZON_HOME_SERVICE_DIR", service_dir)
        .env("HORIZON_AGENT_INTEGRATIONS", "off")
        .stdin(Stdio::null())
        .output()
        .expect("spawn horizon cli with isolated service dir")
}

fn match_service_files(
    service_dir: &Path,
    expected_one: &str,
    expected_two: &str,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let entries: Vec<_> = std::fs::read_dir(service_dir)
        .expect("read service_dir")
        .map(|entry| entry.expect("dir entry").path())
        .collect();
    assert_eq!(
        entries.len(),
        2,
        "two distinct homes must write two distinct service files: {entries:?}"
    );

    let mut matched_one = None;
    let mut matched_two = None;
    for path in &entries {
        let name = path.file_name().and_then(|n| n.to_str()).expect("utf8 filename");
        #[cfg(target_os = "linux")]
        assert!(
            name.starts_with("horizon-home-")
                && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("service")),
            "unexpected Linux unit filename: {name}"
        );
        #[cfg(target_os = "macos")]
        assert!(
            name.starts_with("io.horizon.home.")
                && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("plist")),
            "unexpected macOS plist filename: {name}"
        );
        let body = std::fs::read_to_string(path).expect("read service file");
        if body.contains(expected_one) {
            matched_one = Some(path.clone());
        } else if body.contains(expected_two) {
            matched_two = Some(path.clone());
        }
    }
    (
        matched_one.expect("service file containing absolute relative-config path"),
        matched_two.expect("service file for second HORIZON_HOME"),
    )
}

#[test]
fn horizon_home_cli_accepts_relative_config_and_isolates_multiple_home_services() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_dir = temp.path().join("workdir");
    let user_home = temp.path().join("user-home");
    let horizon_home = user_home.join(".horizon");
    let second_home = temp.path().join("second-home");
    let service_dir = temp.path().join("service-units");
    std::fs::create_dir_all(&work_dir).expect("create work_dir");
    for dir in [&horizon_home, &second_home] {
        std::fs::create_dir_all(dir).expect("create home dir");
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    }
    std::fs::create_dir_all(&service_dir).expect("create service_dir");
    let canon_work_dir = std::fs::canonicalize(&work_dir).unwrap_or_else(|_| work_dir.clone());

    let started_one = run_horizon_cli_isolated_service(
        &work_dir,
        &user_home,
        &horizon_home,
        &service_dir,
        &["--config", "my-settings.sqlite", "home", "--port", "0"],
    );
    assert!(
        started_one.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&started_one.stderr)
    );
    assert!(String::from_utf8_lossy(&started_one.stdout).contains("Horizon home is running on "));

    let started_two = run_horizon_cli_isolated_service(
        &user_home,
        &user_home,
        &second_home,
        &service_dir,
        &["home", "--port", "0"],
    );
    assert!(
        started_two.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&started_two.stderr)
    );
    assert!(String::from_utf8_lossy(&started_two.stdout).contains("Horizon home is running on "));

    let expected_abs = canon_work_dir.join("my-settings.sqlite").display().to_string();
    let second_home_str = second_home.display().to_string();
    let (unit_one, unit_two) = match_service_files(&service_dir, &expected_abs, &second_home_str);

    // Stopping Home 1 removes ONLY Home 1's service file and leaves Home 2 running.
    let stop_one = run_horizon_cli_isolated_service(
        &work_dir,
        &user_home,
        &horizon_home,
        &service_dir,
        &["--config", "my-settings.sqlite", "home", "stop"],
    );
    assert!(
        stop_one.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&stop_one.stderr)
    );
    assert!(!unit_one.exists(), "Home 1 service file must be removed on stop");
    assert!(unit_two.exists(), "Home 2 service file must remain untouched");

    let second_still_alive = run_horizon_cli(&user_home, &second_home, &service_dir, &["home", "devices"]);
    assert!(
        second_still_alive.status.success(),
        "Home 2 must still be running; stderr: {}",
        String::from_utf8_lossy(&second_still_alive.stderr)
    );

    let stop_two =
        run_horizon_cli_isolated_service(&user_home, &user_home, &second_home, &service_dir, &["home", "stop"]);
    assert!(
        stop_two.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&stop_two.stderr)
    );
    assert!(!unit_two.exists(), "Home 2 service file must be removed on stop");
}

fn stdout_of(output: &Output) -> String {
    assert!(
        output.status.success(),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn horizon_home_restart_drains_reports_cancels_and_restarts_the_daemon_in_place() {
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user-home");
    let horizon_home = user_home.join(".horizon");
    let service_dir = temp.path().join("service-units");
    std::fs::create_dir_all(&horizon_home).expect("create horizon_home");
    std::fs::set_permissions(&horizon_home, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    std::fs::create_dir_all(&service_dir).expect("create service_dir");
    let log = std::fs::File::create(temp.path().join("home.log")).expect("log");

    let mut daemon = Command::new(env!("CARGO_BIN_EXE_horizon"))
        .args(["home", "run", "--port", "0", "--tailnet-ip", "127.0.0.1"])
        .current_dir(&user_home)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &user_home)
        .env("HORIZON_HOME", &horizon_home)
        .env("HORIZON_HOME_SERVICE_DIR", &service_dir)
        .env("HORIZON_AGENT_INTEGRATIONS", "off")
        .stdin(Stdio::null())
        .stdout(log.try_clone().expect("log clone"))
        .stderr(log)
        .spawn()
        .expect("spawn horizon home run");
    let cli = |args: &[&str]| run_horizon_cli(&user_home, &horizon_home, &service_dir, args);
    let wait_for = |message: &str, mut ready: Box<dyn FnMut() -> bool + '_>| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !ready() {
            assert!(Instant::now() < deadline, "{message}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    wait_for(
        "the home did not answer",
        Box::new(|| cli(&["home", "restart", "--status"]).status.success()),
    );
    assert_eq!(
        stdout_of(&cli(&["home", "restart", "--status"])),
        "No restart is pending.\n"
    );

    let requested = stdout_of(&cli(&["home", "restart", "--drain", "1m", "--reason", "test update"]));
    assert!(
        requested.starts_with("Horizon home restarts in 1 min (test update), or earlier when no agent panel works."),
        "{requested}"
    );
    assert!(horizon_home.join("restart-drain/notice.json").is_file());
    let pending = stdout_of(&cli(&["home", "restart", "--status"]));
    assert!(
        pending.starts_with("A restart is pending: Horizon home restarts in 1 min (test update)"),
        "{pending}"
    );
    assert_eq!(
        stdout_of(&cli(&["home", "restart", "--cancel"])),
        "Cancelled the restart (test update).\n"
    );
    assert!(!horizon_home.join("restart-drain/notice.json").exists());
    let again = cli(&["home", "restart", "--cancel"]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("no restart is pending"));

    stdout_of(&cli(&["home", "restart", "--drain", "0s"]));
    // Until the process ends, the old home reports the pending or started
    // restart. Only the new process image reports that no restart is pending.
    wait_for(
        "the home did not restart in place",
        Box::new(|| {
            let status = cli(&["home", "restart", "--status"]);
            status.status.success() && String::from_utf8_lossy(&status.stdout) == "No restart is pending.\n"
        }),
    );
    assert!(
        daemon.try_wait().expect("try_wait").is_none(),
        "the restarted home keeps the process ID"
    );
    assert!(!horizon_home.join("restart-drain/notice.json").exists());

    // A stop during a pending drain removes the notice, so no agent gets it
    // after the home has ended.
    stdout_of(&cli(&["home", "restart", "--drain", "10m", "--reason", "stop test"]));
    assert!(horizon_home.join("restart-drain/notice.json").is_file());
    assert!(stdout_of(&cli(&["home", "stop"])).contains("Stopped Horizon home."));
    let status = daemon.wait().expect("wait for the home");
    assert!(status.success(), "{status:?}");
    assert!(
        !horizon_home.join("restart-drain/notice.json").exists(),
        "a stop during a drain leaves no notice"
    );
}
