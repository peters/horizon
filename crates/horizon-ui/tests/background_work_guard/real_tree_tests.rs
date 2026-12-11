//! Mutation proofs on real files: each test copies one real source file into
//! an empty tree, takes that file's rows from the real tables, and changes
//! the source or the rows in memory.

use std::fs;

use super::tables::{G1_ALLOWLIST, G2_CLASSIFIED, G3_ALLOWLIST};
use crate::{ClassifiedEntry, SiteEntry, check_fixture, workspace_root};

struct RealFile {
    rel: &'static str,
    source: String,
    g1: Vec<SiteEntry<'static>>,
    g2: Vec<ClassifiedEntry<'static>>,
    g3: Vec<SiteEntry<'static>>,
}

impl RealFile {
    fn read(rel: &'static str) -> Self {
        let source = fs::read_to_string(workspace_root().join(rel)).unwrap_or_else(|err| panic!("read {rel}: {err}"));
        Self {
            rel,
            source,
            g1: G1_ALLOWLIST.iter().filter(|row| row.0 == rel).copied().collect(),
            g2: G2_CLASSIFIED.iter().filter(|row| row.0 == rel).copied().collect(),
            g3: G3_ALLOWLIST.iter().filter(|row| row.0 == rel).copied().collect(),
        }
    }

    fn g3_without(&self, sites: &[&str]) -> Vec<SiteEntry<'static>> {
        for site in sites {
            assert!(
                self.g3.iter().any(|row| row.1 == *site),
                "G3_ALLOWLIST has no row for {} [{site}]",
                self.rel
            );
        }
        self.g3.iter().filter(|row| !sites.contains(&row.1)).copied().collect()
    }

    fn check(&self, source: &str, g3: &[SiteEntry<'static>]) -> Result<(), String> {
        check_fixture(&[(self.rel, source)], &self.g1, &self.g2, g3)
    }

    fn replace(&self, from: &str, to: &str) -> String {
        assert!(
            self.source.contains(from),
            "{} no longer contains the text that this mutation changes:\n{from}",
            self.rel
        );
        self.source.replace(from, to)
    }
}

/// Proves for `sites` of a real file: the real rows pass, each site is a
/// finding without its row, and after `migrate` rewrites the gates to
/// `PeriodicGate` the file passes without the rows and the rows are stale.
fn assert_private_gates_are_caught_and_periodic_gate_is_accepted(
    file: &RealFile,
    sites: &[&str],
    migrate: &[(&str, &str)],
) {
    file.check(&file.source, &file.g3)
        .unwrap_or_else(|err| panic!("the real {} must pass with its real rows:\n{err}", file.rel));

    let without_rows = file.g3_without(sites);
    let err = file
        .check(&file.source, &without_rows)
        .expect_err("the private wall-clock gates must be findings without their rows");
    for site in sites {
        assert!(
            err.lines()
                .any(|line| line.contains("without PeriodicGate") && line.contains(&format!(" [{site}] "))),
            "expected a finding for [{site}], got:\n{err}"
        );
    }
    assert_eq!(
        err.lines().count(),
        sites.len(),
        "only these sites are findings:\n{err}"
    );

    let mut migrated = file.source.clone();
    for (from, to) in migrate {
        assert!(migrated.contains(from), "{} no longer contains:\n{from}", file.rel);
        migrated = migrated.replace(from, to);
    }
    file.check(&migrated, &without_rows)
        .unwrap_or_else(|err| panic!("{} must pass once the gates use PeriodicGate:\n{err}", file.rel));

    let err = file
        .check(&migrated, &file.g3)
        .expect_err("the rows of migrated gates must be stale");
    for site in sites {
        assert!(
            err.lines()
                .any(|line| line.starts_with("stale G3_ALLOWLIST entry") && line.contains(&format!(" [{site}] "))),
            "expected a stale row for [{site}], got:\n{err}"
        );
    }
}

#[test]
fn mutation_proof_real_session_rs_catches_private_gates_and_accepts_periodic_gate() {
    let file = RealFile::read("crates/horizon-ui/src/app/session.rs");
    assert_private_gates_are_caught_and_periodic_gate_is_accepted(
        &file,
        &[
            "impl HorizonApp / fn refresh_active_session_lease",
            "impl HorizonApp / fn refresh_session_catalog_for_picker",
            "impl HorizonApp / fn provider_refresh_is_due",
        ],
        &[
            (
                "active_session\n            .last_lease_refresh\n            .is_some_and(|last_refresh| last_refresh.elapsed() < LEASE_REFRESH_INTERVAL)",
                "!active_session.lease_gate.due(&self.background, Instant::now(), LEASE_REFRESH_INTERVAL)",
            ),
            (
                "self\n            .session_catalog_refresh\n            .picker_times\n            .get(&kind)\n            .is_none_or(|last| last.elapsed() >= SESSION_CATALOG_REFRESH_INTERVAL)",
                "self.session_catalog_refresh.refresh_gate.due_since(&self.background, last, Instant::now(), SESSION_CATALOG_REFRESH_INTERVAL)",
            ),
            (
                "last_refresh.is_none_or(|last| last.elapsed() >= SESSION_CATALOG_REFRESH_INTERVAL)",
                "self.session_catalog_refresh.refresh_gate.due_since(&self.background, last_refresh, Instant::now(), SESSION_CATALOG_REFRESH_INTERVAL)",
            ),
        ],
    );
}

#[test]
fn mutation_proof_real_lifecycle_rs_catches_private_gate_and_accepts_periodic_gate() {
    let file = RealFile::read("crates/horizon-ui/src/app/lifecycle.rs");
    assert_private_gates_are_caught_and_periodic_gate_is_accepted(
        &file,
        &["impl HorizonApp / fn poll_config_reload_at"],
        &[(
            "self\n            .config_last_check\n            .is_some_and(|t| now.saturating_duration_since(t) < CONFIG_RELOAD_CHECK_INTERVAL)",
            "!self.config_reload_gate.due(&self.background, now, CONFIG_RELOAD_CHECK_INTERVAL)",
        )],
    );
}

#[test]
fn mutation_proof_real_core_named_secrets_workbench_catches_private_gate_and_accepts_periodic_gate() {
    let file = RealFile::read("crates/horizon-core/src/named_secrets/workbench.rs");
    assert!(
        !file.g2.is_empty(),
        "this horizon-core file is in the G3 scope through its G2 rows"
    );
    assert_private_gates_are_caught_and_periodic_gate_is_accepted(
        &file,
        &["impl NamedSecretWorkbench / fn refresh_if_stale"],
        &[(
            "self\n            .asked_at\n            .is_none_or(|asked_at| asked_at.elapsed() >= REVALIDATE_AFTER)",
            "self.revalidate_gate.due_since(&self.background, self.asked_at, Instant::now(), REVALIDATE_AFTER)",
        )],
    );
}

/// The review finding on the real file: three `fn poll`, one of them with a
/// wall-clock gate.
#[test]
fn mutation_proof_real_clone_step_driver_rows_name_one_poll_each() {
    const LOCAL_POLL: &str = "impl LocalCloneDriver / fn poll";
    const REMOTE_POLL: &str = "impl RemoteCloneDriver / fn poll";
    let file = RealFile::read("crates/horizon-ui/src/dir_picker/clone_step_driver.rs");

    assert_eq!(
        file.source.matches("fn poll(").count(),
        3,
        "the file must still have three functions named poll"
    );
    assert!(file.g3.iter().any(|row| row.1 == LOCAL_POLL), "{LOCAL_POLL} has a row");
    assert!(
        !file
            .g3
            .iter()
            .any(|row| row.1.ends_with("CloneDriver / fn poll") && row.1 != LOCAL_POLL),
        "no other poll has a row"
    );
    file.check(&file.source, &file.g3)
        .unwrap_or_else(|err| panic!("the real file must pass with its real rows:\n{err}"));

    let remote_poll_head = "        let mut updates = Vec::new();\n        self.poll_probe(";
    let private_timer = "        if self.last_private_poll.elapsed() >= PRIVATE_POLL_INTERVAL {\n            self.start_private_work();\n        }\n";
    let with_timer_in_remote_poll = file.replace(
        remote_poll_head,
        &format!("        let mut updates = Vec::new();\n{private_timer}        self.poll_probe("),
    );
    let err = file
        .check(&with_timer_in_remote_poll, &file.g3)
        .expect_err("a new private timer in RemoteCloneDriver::poll must not hide behind the row of another poll");
    assert!(
        err.lines().count() == 1 && err.contains("without PeriodicGate") && err.contains(&format!(" [{REMOTE_POLL}] ")),
        "expected exactly one finding for [{REMOTE_POLL}], got:\n{err}"
    );

    let migrated_local_poll = file
        .replace(
            "            let elapsed = now.saturating_duration_since(*scheduled_at);\n            if elapsed >= DEST_CHECK_DEBOUNCE {",
            "            if self.dest_check_gate.due_since(&self.background, Some(*scheduled_at), now, DEST_CHECK_DEBOUNCE) {",
        )
        .replace(
            "ctx.request_repaint_after(DEST_CHECK_DEBOUNCE.saturating_sub(elapsed));",
            "ctx.request_repaint_after(self.dest_check_gate.remaining(now, DEST_CHECK_DEBOUNCE));",
        );
    let err = file
        .check(&migrated_local_poll, &file.g3)
        .expect_err("the row of a migrated LocalCloneDriver::poll must be stale");
    assert!(
        err.lines().count() == 1
            && err.starts_with("stale G3_ALLOWLIST entry")
            && err.contains(&format!(" [{LOCAL_POLL}] ")),
        "expected exactly one stale row for [{LOCAL_POLL}], got:\n{err}"
    );
    file.check(&migrated_local_poll, &file.g3_without(&[LOCAL_POLL]))
        .expect("the migrated file must pass without that row");

    let migrated_and_new_timer = migrated_local_poll.replace(
        remote_poll_head,
        &format!("        let mut updates = Vec::new();\n{private_timer}        self.poll_probe("),
    );
    let err = file
        .check(&migrated_and_new_timer, &file.g3)
        .expect_err("a migrated poll and a new timer in another poll must both be findings");
    assert!(
        err.contains(&format!("stale G3_ALLOWLIST entry {} [{LOCAL_POLL}]", file.rel))
            && err.contains(&format!(" [{REMOTE_POLL}] ")),
        "{err}"
    );

    let second_timer_in_local_poll = file.replace(
        "    fn poll(&mut self, ctx: &Context, now: Instant) -> Vec<DriverPollUpdate> {\n        let mut updates = Vec::new();\n",
        &format!(
            "    fn poll(&mut self, ctx: &Context, now: Instant) -> Vec<DriverPollUpdate> {{\n        let mut updates = Vec::new();\n{private_timer}"
        ),
    );
    let err = file
        .check(&second_timer_in_local_poll, &file.g3)
        .expect_err("a second private timer beside the listed one must be a finding");
    assert!(
        err.lines().count() == 1
            && err.contains("wall-clock gate count changed")
            && err.contains(&format!(" [{LOCAL_POLL}] ")),
        "{err}"
    );
}

/// G1 on a real file: a thread start that moves to another function of the
/// same file keeps the file's count, and must still be a finding.
#[test]
fn mutation_proof_real_keep_running_spawn_row_names_one_function() {
    let file = RealFile::read("crates/horizon-ui/src/app/keep_running.rs");
    assert!(!file.g1.is_empty(), "the file has G1 rows");
    file.check(&file.source, &file.g3)
        .unwrap_or_else(|err| panic!("the real file must pass with its real rows:\n{err}"));

    let with_new_function = format!(
        "{}\nfn start_private_worker() {{\n    let _ = thread::spawn(|| {{}});\n}}\n",
        file.source
    );
    let err = file
        .check(&with_new_function, &file.g3)
        .expect_err("a new thread in another function of a listed file must be a finding");
    assert!(
        err.lines().count() == 1 && err.contains("new thread in") && err.contains(" [fn start_private_worker] "),
        "{err}"
    );
}
