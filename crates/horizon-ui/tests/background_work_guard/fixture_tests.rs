//! Fixtures for what a hit is: spawn shapes, wall-clock shapes, `#[cfg(test)]`
//! stripping, and stale rows.

use super::tables::SpawnClass;
use crate::check_fixture;

#[test]
fn guard_rejects_split_helper_and_caller_g3_fixture() {
    const REL: &str = "crates/horizon-ui/src/app/split_starter.rs";
    let private_gate = r#"
impl App {
    fn provider_refresh_is_due(&self) -> bool {
        self.last_refresh.is_none_or(|last| last.elapsed() >= SESSION_CATALOG_REFRESH_INTERVAL)
    }

    fn request_provider_catalog_refresh_if_due(&mut self) {
        if self.provider_refresh_is_due() {
            self.spawn_session_catalog_refresh();
        }
    }

    fn spawn_session_catalog_refresh(&self) {
        let _ = self.background.spawn(WorkSource::SessionCatalog, "catalog", |t| t.finish_quiet());
    }
}
"#;
    let err = check_fixture(&[(REL, private_gate)], &[], &[], &[])
        .expect_err("split helper private time check must fail G3 even when ticket start is in another fn");
    assert!(
        err.contains("wall-clock gate without PeriodicGate") && err.contains("[impl App / fn provider_refresh_is_due]"),
        "expected split helper finding on provider_refresh_is_due, got:\n{err}"
    );

    let periodic_gate = private_gate.replace(
        "self.last_refresh.is_none_or(|last| last.elapsed() >= SESSION_CATALOG_REFRESH_INTERVAL)",
        "self.refresh_gate.due(&self.background, Instant::now(), SESSION_CATALOG_REFRESH_INTERVAL)",
    );
    assert_ne!(periodic_gate, private_gate);
    check_fixture(&[(REL, &periodic_gate)], &[], &[], &[])
        .expect("split helper using PeriodicGate must pass G3 without allowlist");
}

#[test]
fn guard_rejects_next_due_comparison_without_elapsed_in_g3_fixture() {
    let err = check_fixture(
        &[(
            "crates/horizon-ui/src/app/next_due_gate.rs",
            "fn poll_later(&mut self, now: Instant) {\n    if self.next_due.is_some_and(|at| now < at) {\n        return;\n    }\n    self.next_due = Some(now + CHECK_EVERY);\n}\n",
        )],
        &[],
        &[],
        &[],
    )
    .expect_err("now < next_due comparison without elapsed() must fail G3");
    assert!(
        err.contains("wall-clock gate without PeriodicGate") && err.contains("[fn poll_later]"),
        "expected next_due comparison finding, got:\n{err}"
    );
}

#[test]
fn guard_rejects_second_private_timer_in_function_already_using_periodic_gate() {
    let err = check_fixture(
        &[(
            "crates/horizon-ui/src/app/cooccurrence_bypass.rs",
            "fn poll_both(&mut self, now: Instant) {\n    let _ = self.gate.due(&self.background, now, EVERY);\n    if self.other_last.elapsed() >= OTHER_INTERVAL {\n        self.start_other();\n    }\n}\n",
        )],
        &[],
        &[],
        &[],
    )
    .expect_err("PeriodicGate in same fn must not hide a second private wall-clock gate");
    assert!(err.contains("[fn poll_both]"), "{err}");
}

#[test]
fn guard_rejects_stale_g3_allowlist_entry() {
    const REL: &str = "crates/horizon-ui/src/app/clean_gate.rs";
    let err = check_fixture(
        &[(
            REL,
            "fn poll_clean(&mut self, now: Instant) {\n    if self.gate.due(&self.background, now, EVERY) {}\n}\n",
        )],
        &[],
        &[],
        &[(REL, "fn poll_clean", 1, "migrated to PeriodicGate")],
    )
    .expect_err("stale G3_ALLOWLIST entry must fail the guard");
    assert!(err.contains("stale G3_ALLOWLIST entry"), "{err}");
}

#[test]
fn guard_rejects_private_gate_in_migrated_core_file_without_raw_spawns() {
    let err = check_fixture(
        &[(
            "crates/horizon-core/src/migrated_worker.rs",
            "fn maybe_refresh(&mut self, bg: &BackgroundWork) {\n    if self.last.elapsed() >= REVALIDATE_AFTER {\n        let _t = bg.begin(WorkSource::NamedSecrets);\n    }\n}\n",
        )],
        &[],
        &[],
        &[],
    )
    .expect_err("migrated horizon-core file referencing BackgroundWork must stay G3-guarded");
    assert!(err.contains("[fn maybe_refresh]"), "{err}");
}

#[test]
fn guard_rejects_bare_spawn_in_g1_fixture() {
    const REL: &str = "crates/horizon-ui/src/app/rogue_worker.rs";
    let err = check_fixture(
        &[(
            REL,
            "pub fn launch() {\n    let _ = std::thread::spawn(move || {});\n}\n",
        )],
        &[],
        &[],
        &[],
    )
    .expect_err("bare std::thread::spawn in scanned G1 path must fail the guard");
    assert!(err.contains(&format!("new thread in {REL}:2 [fn launch]")), "{err}");
}

#[test]
fn guard_rejects_stale_allowlist_entry_when_spawn_is_removed() {
    const REL: &str = "crates/horizon-ui/src/app/migrated.rs";
    let err = check_fixture(
        &[(REL, "pub fn launch() {}\n")],
        &[(REL, "fn launch", 1, "already migrated")],
        &[],
        &[],
    )
    .expect_err("stale G1_ALLOWLIST entry must fail the guard");
    assert!(err.contains(&format!("stale G1_ALLOWLIST entry {REL}")), "{err}");
}

#[test]
fn guard_rejects_unclassified_core_spawn_in_g2_fixture() {
    const REL: &str = "crates/horizon-core/src/rogue_core.rs";
    let err = check_fixture(
        &[(
            REL,
            "pub fn start() {\n    let _ = std::thread::Builder::new().spawn(|| {});\n}\n",
        )],
        &[],
        &[],
        &[],
    )
    .expect_err("unclassified horizon-core spawn must fail G2");
    assert!(
        err.contains(&format!("new thread in {REL}:2")) && err.contains("classify it"),
        "{err}"
    );
}

#[test]
fn guard_rejects_unclassified_spawn_in_other_workspace_crate() {
    const REL: &str = "crates/horizon-conversation/src/rogue_crate_worker.rs";
    let err = check_fixture(
        &[(REL, "pub fn start() {\n    let _ = std::thread::spawn(|| {});\n}\n")],
        &[],
        &[],
        &[],
    )
    .expect_err("unclassified spawn in any crates/*/src crate must fail G2");
    assert!(err.contains(&format!("new thread in {REL}:2")), "{err}");
}

#[test]
fn guard_rejects_tokio_and_multiline_aliased_thread_spawns_in_g1() {
    let err = check_fixture(
        &[
            (
                "crates/horizon-ui/src/app/tokio_rogue.rs",
                "pub fn start() {\n    let _ = tokio::task::spawn_blocking(|| {});\n}\n",
            ),
            (
                "crates/horizon-ui/src/app/multiline_use_rogue.rs",
                "use std::thread::{\n    spawn,\n};\npub fn start() {\n    let _ = spawn(|| {});\n}\n",
            ),
            (
                "crates/horizon-ui/src/app/alias_rogue.rs",
                "use std::thread as th;\npub fn start() {\n    let _ = th::spawn(|| {});\n}\n",
            ),
        ],
        &[],
        &[],
        &[],
    )
    .expect_err("tokio, multi-line thread imports, and aliased thread imports must fail G1");
    for file in ["tokio_rogue.rs:2", "multiline_use_rogue.rs:5", "alias_rogue.rs:3"] {
        assert!(err.contains(file), "expected {file} in G1 errors, got:\n{err}");
    }
}

#[test]
fn guard_sees_spawn_and_time_gate_after_cfg_test_struct_field() {
    let err = check_fixture(
        &[(
            "crates/horizon-ui/src/app/cfg_test_field.rs",
            r"
struct State {
    #[cfg(test)]
    test_only: usize,
    last_check: std::time::Instant,
}

impl State {
    fn hidden_after_field(&self) {
        if self.last_check.elapsed() >= INTERVAL {
            let _ = std::thread::spawn(|| {});
        }
    }
}
",
        )],
        &[],
        &[],
        &[],
    )
    .expect_err("comma-terminated #[cfg(test)] struct field must not hide following prod code");
    assert!(
        err.contains("new thread in")
            && err.contains("wall-clock gate without PeriodicGate")
            && err.matches("[impl State / fn hidden_after_field]").count() == 2,
        "expected both G1 and G3 findings after #[cfg(test)] field, got:\n{err}"
    );
}

#[test]
fn guard_accepts_time_gated_start_using_periodic_gate() {
    check_fixture(
        &[(
            "crates/horizon-ui/src/app/gated_timer.rs",
            "fn poll_later(&mut self, now: Instant) {\n    if !self.gate.due(&self.background, now, every) {\n        return;\n    }\n    let _t = self.background.begin(WorkSource::SettingsIo);\n}\n",
        )],
        &[],
        &[],
        &[],
    )
    .expect("PeriodicGate usage must pass G3");
}

#[test]
fn guard_refuses_a_file_that_does_not_parse() {
    let err = check_fixture(
        &[(
            "crates/horizon-ui/src/app/broken.rs",
            "fn start() {\n    let values = [1, 2;\n}\n",
        )],
        &[],
        &[],
        &[],
    )
    .expect_err("a file that the parser cannot read must fail, never pass");
    assert!(
        err.contains("crates/horizon-ui/src/app/broken.rs: the file does not parse"),
        "{err}"
    );
}

/// Each case here PASSES the guard. They are the first four stated limits in
/// `docs/architecture/ui-thread.md`: a source scan does not know types, values
/// or the call graph. If a case starts to fail, the scan became stricter;
/// then update that document.
#[test]
fn stated_limits_of_the_source_scan() {
    const UI: &str = "crates/horizon-ui/src/app/limits_fixture.rs";

    // 1. A different timer with the same hit count in a listed function.
    let listed = [(UI, "fn poll", 2, "fixture reason")];
    for timer in [
        "if self.toast_shown.elapsed() >= TOAST_INTERVAL { self.hide_toast(); }",
        "if self.last_fetch.elapsed() >= FETCH_INTERVAL { self.start_fetch(); }",
    ] {
        let source = format!("fn poll(&mut self) {{ {timer} }}\n");
        check_fixture(&[(UI, &source)], &[], &[], &listed).expect("limit 1: the count is the same");
    }

    // 2. A time comparison that has no time name.
    check_fixture(
        &[(
            UI,
            "fn poll(&mut self, t: Instant) {\n    if self.stamp + self.gap > t {\n        return;\n    }\n    self.start();\n}\n",
        )],
        &[],
        &[],
        &[],
    )
    .expect("limit 2: the scan does not know that these values are times");

    // 3. A time check and a thread start behind a call.
    check_fixture(
        &[
            (
                UI,
                "fn poll(&mut self) {\n    if is_stale(self.stamp) {\n        run_detached(|| {});\n    }\n}\n",
            ),
            (
                "crates/horizon-ui/src/limits_helper.rs",
                "pub fn is_stale(at: Instant) -> bool {\n    at.elapsed() >= STALE_INTERVAL\n}\n",
            ),
            (
                "crates/horizon-core/src/limits_helper.rs",
                "pub fn run_detached(job: impl FnOnce() + Send + 'static) {\n    let _ = std::thread::spawn(job);\n}\n",
            ),
        ],
        &[],
        &[(
            "crates/horizon-core/src/limits_helper.rs",
            "fn run_detached",
            1,
            SpawnClass::NotWindow,
            "fixture helper",
        )],
        &[],
    )
    .expect("limit 3: only the helper is a site, not its caller");

    // 4. A method that starts a thread with a different shape.
    check_fixture(
        &[(
            UI,
            "fn start(&self) {\n    self.pool.execute(move || {});\n    self.other.spawn(WorkSource::Paste, move || {});\n}\n",
        )],
        &[],
        &[],
        &[],
    )
    .expect("limit 4: the scan does not know the type of the receiver");
}
