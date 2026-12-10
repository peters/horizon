//! Source-scan guard enforcing the `BackgroundWork` rules (clauses G1, G2, G3).
//!
//! - **G1:** No raw `thread::spawn`, `thread::Builder`, `thread::scope`,
//!   `tokio::spawn` / `spawn_blocking` / `runtime::Builder`, `rayon::*`, or
//!   `crossbeam::scope` (including multi-line or aliased imports) in
//!   `crates/horizon-ui/src/app/**`, `dir_picker/**`,
//!   `conversation_view/image_cache/**`, and `G1_EXTRA_FILES`. Unmigrated sites
//!   live in `G1_ALLOWLIST` with exact counts so additions fail immediately and
//!   completed migrations cannot leave stale entries.
//! - **G2:** Every raw spawn across all workspace crates (`crates/*/src`,
//!   except the registry in `background_work.rs`) outside G1 must appear in
//!   `G2_CLASSIFIED` with its exact count and class (`Ticketed`, `PanelOutput`,
//!   or `NotWindow`).
//! - **G3:** In every guarded file (all G1 UI files, all `horizon-core`
//!   `Ticketed` files, all migrated `horizon-core` files referencing
//!   `BackgroundWork`, `G3_EXTRA_CORE_FILES`, and `background_work.rs` outside
//!   `impl PeriodicGate`), every wall-clock elapsed check or wall-clock
//!   comparison is a finding unless listed with a reason in `G3_ALLOWLIST`.
//!   `G3_ALLOWLIST` is exact in both directions (no stale entries, size asserted).

mod background_work_guard {
    pub(crate) mod scanner;
    pub(crate) mod tables;
}

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use background_work_guard::scanner::{self, Token, WallClockFinding};
use background_work_guard::tables::{
    G1_ALLOWLIST, G1_ALLOWLIST_EXPECTED_LEN, G1_ALLOWLIST_EXPECTED_SPAWNS, G1_EXTRA_FILES, G2_CLASSIFIED,
    G2_CLASSIFIED_EXPECTED_LEN, G2_TICKETED_EXPECTED_LEN, G3_ALLOWLIST, G3_ALLOWLIST_EXPECTED_LEN, G3_EXTRA_CORE_FILES,
    REGISTRY_EXPECTED_SPAWNS, REGISTRY_FILE, SpawnClass,
};

struct GuardConfig<'a> {
    g1_allowlist: &'a [(&'a str, usize, &'a str)],
    g2_classified: &'a [(&'a str, usize, SpawnClass, &'a str)],
    g3_allowlist: &'a [(&'a str, &'a str, &'a str)],
    check_registry: bool,
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn is_test_path(rel: &str) -> bool {
    let path = Path::new(rel);
    for component in path.components() {
        let part = component.as_os_str().to_string_lossy();
        if part == "tests" || part.ends_with("_tests") {
            return true;
        }
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name == "tests.rs" || name == "test_support.rs" || name.ends_with("_tests.rs"))
}

fn is_g1_path(rel: &str) -> bool {
    rel.starts_with("crates/horizon-ui/src/app/")
        || rel.starts_with("crates/horizon-ui/src/dir_picker/")
        || rel.starts_with("crates/horizon-ui/src/conversation_view/image_cache/")
        || G1_EXTRA_FILES.contains(&rel)
}

fn is_g3_guarded(rel: &str, tokens: &[Token], g2_table: &BTreeMap<&str, (usize, SpawnClass)>) -> bool {
    is_g1_path(rel)
        || rel == REGISTRY_FILE
        || g2_table
            .get(rel)
            .is_some_and(|(_, class)| *class == SpawnClass::Ticketed)
        || (rel.starts_with("crates/horizon-core/src/") && scanner::uses_background_work(tokens))
        || G3_EXTRA_CORE_FILES.contains(&rel)
}

fn collect_rs_files(dir: &Path, root: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|entry| entry.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_rs_files(&path, root, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            let rel = path
                .strip_prefix(root)
                .expect("relative path")
                .to_string_lossy()
                .replace('\\', "/");
            if !is_test_path(&rel) {
                out.push((rel, path));
            }
        }
    }
}

fn collect_workspace_crate_files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    let crates_dir = root.join("crates");
    let Ok(entries) = fs::read_dir(&crates_dir) else {
        return files;
    };
    let mut crate_dirs: Vec<PathBuf> = entries.filter_map(|entry| entry.ok().map(|e| e.path())).collect();
    crate_dirs.sort();
    for crate_dir in crate_dirs {
        let src_dir = crate_dir.join("src");
        if src_dir.is_dir() {
            collect_rs_files(&src_dir, root, &mut files);
        }
    }
    files
}

fn validate_tables(config: &GuardConfig<'_>, errors: &mut Vec<String>) {
    let mut seen_g1 = BTreeSet::new();
    for (file, _, _) in config.g1_allowlist {
        if !seen_g1.insert(*file) {
            errors.push(format!("duplicate G1_ALLOWLIST entry {file}"));
        }
    }
    let mut seen_g2 = BTreeSet::new();
    for (file, _, _, _) in config.g2_classified {
        if !seen_g2.insert(*file) {
            errors.push(format!("duplicate G2_CLASSIFIED entry {file}"));
        }
    }
    let mut seen_g3 = BTreeSet::new();
    for (file, fn_name, reason) in config.g3_allowlist {
        if reason.trim().is_empty() {
            errors.push(format!("empty reason in G3_ALLOWLIST entry {file}::{fn_name}"));
        }
        if !seen_g3.insert((*file, *fn_name)) {
            errors.push(format!("duplicate G3_ALLOWLIST entry {file}::{fn_name}"));
        }
    }
}

fn validate_g1_and_g2(
    config: &GuardConfig<'_>,
    seen_g1: &BTreeMap<String, Vec<usize>>,
    seen_g2: &BTreeMap<String, Vec<usize>>,
    g1_allow: &BTreeMap<&str, usize>,
    g2_table: &BTreeMap<&str, (usize, SpawnClass)>,
    errors: &mut Vec<String>,
) {
    for (rel, lines) in seen_g1 {
        match g1_allow.get(rel.as_str()) {
            Some(&expected) if expected == lines.len() => {}
            Some(&expected) => errors.push(format!(
                "G1 spawn count mismatch in {rel} (lines {lines:?}): expected {expected}, found {}: \
                 start new threads with BackgroundWork::spawn or update G1_ALLOWLIST",
                lines.len()
            )),
            None => errors.push(format!(
                "new thread in {rel}:{}: start it with BackgroundWork::spawn or BackgroundWork::spawn_service",
                lines[0]
            )),
        }
    }
    for (file, expected, _) in config.g1_allowlist {
        if !seen_g1.contains_key(*file) {
            errors.push(format!(
                "stale G1_ALLOWLIST entry {file} (expected {expected}, found 0): remove it from tables.rs"
            ));
        }
    }

    for (rel, lines) in seen_g2 {
        match g2_table.get(rel.as_str()) {
            Some(&(expected, _class)) if expected == lines.len() => {}
            Some(&(expected, class)) => errors.push(format!(
                "new thread in {rel}:{}: expected {expected} ({class:?}), found {}: \
                 start it with BackgroundWork::spawn, or classify it in background_work_guard",
                lines[0],
                lines.len()
            )),
            None => errors.push(format!(
                "new thread in {rel}:{}: start it with BackgroundWork::spawn, or classify it in background_work_guard",
                lines[0]
            )),
        }
    }
    for (file, expected, class, _) in config.g2_classified {
        if !seen_g2.contains_key(*file) {
            errors.push(format!(
                "stale G2_CLASSIFIED entry {file} (expected {expected}, {class:?}, found 0): remove it from tables.rs"
            ));
        }
    }
}

fn validate_g3(
    config: &GuardConfig<'_>,
    seen_g3: &BTreeMap<(String, String), WallClockFinding>,
    errors: &mut Vec<String>,
) {
    let allowed: BTreeSet<(&str, &str)> = config
        .g3_allowlist
        .iter()
        .map(|(file, fn_name, _)| (*file, *fn_name))
        .collect();

    for ((rel, fn_name), finding) in seen_g3 {
        if !allowed.contains(&(rel.as_str(), fn_name.as_str())) {
            errors.push(format!(
                "wall-clock gate without PeriodicGate in {rel}:{} (fn {} at line {}; matched {}): \
                 use PeriodicGate or add a reasoned entry to G3_ALLOWLIST",
                finding.hit_line, finding.fn_name, finding.fn_line, finding.detail
            ));
        }
    }
    for (file, fn_name, _) in config.g3_allowlist {
        if !seen_g3.contains_key(&((*file).to_owned(), (*fn_name).to_owned())) {
            errors.push(format!(
                "stale G3_ALLOWLIST entry {file}::{fn_name}: remove it from tables.rs"
            ));
        }
    }
}

fn check_workspace_sources(root: &Path, config: &GuardConfig<'_>) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    validate_tables(config, &mut errors);

    let files = collect_workspace_crate_files(root);
    let g1_allow: BTreeMap<&str, usize> = config
        .g1_allowlist
        .iter()
        .map(|(file, count, _)| (*file, *count))
        .collect();
    let g2_table: BTreeMap<&str, (usize, SpawnClass)> = config
        .g2_classified
        .iter()
        .map(|(file, count, class, _)| (*file, (*count, *class)))
        .collect();

    let mut seen_g1: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut seen_g2: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut seen_g3: BTreeMap<(String, String), WallClockFinding> = BTreeMap::new();
    let mut registry_spawns: Option<Vec<usize>> = None;

    for (rel, path) in &files {
        let source = fs::read_to_string(path).unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
        let tokens = scanner::production_tokens(&source);
        let spawns = scanner::find_raw_spawns(&tokens);

        if is_g3_guarded(rel, &tokens, &g2_table) {
            let exempt_pg = rel == REGISTRY_FILE;
            for finding in scanner::find_wall_clock_gates(&tokens, exempt_pg) {
                seen_g3.entry((rel.clone(), finding.fn_name.clone())).or_insert(finding);
            }
        }

        if rel == REGISTRY_FILE {
            registry_spawns = Some(spawns);
            continue;
        }
        if is_g1_path(rel) {
            if !spawns.is_empty() {
                seen_g1.insert(rel.clone(), spawns);
            }
        } else if !spawns.is_empty() {
            seen_g2.insert(rel.clone(), spawns);
        }
    }

    if config.check_registry {
        match registry_spawns {
            Some(lines) if lines.len() == REGISTRY_EXPECTED_SPAWNS => {}
            Some(lines) => errors.push(format!(
                "expected {REGISTRY_EXPECTED_SPAWNS} spawn in {REGISTRY_FILE}, found {} ({lines:?})",
                lines.len()
            )),
            None => errors.push(format!("missing registry file {REGISTRY_FILE}")),
        }
    }

    validate_g1_and_g2(config, &seen_g1, &seen_g2, &g1_allow, &g2_table, &mut errors);
    validate_g3(config, &seen_g3, &mut errors);

    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

fn write_fixture_file(root: &Path, rel: &str, content: &str) {
    let target = root.join(rel);
    fs::create_dir_all(target.parent().expect("fixture parent")).expect("mkdir fixture");
    fs::write(&target, content).expect("write fixture");
}

#[test]
fn workspace_obeys_background_work_spawn_and_gate_guard() {
    assert_eq!(
        G1_ALLOWLIST.len(),
        G1_ALLOWLIST_EXPECTED_LEN,
        "update G1_ALLOWLIST_EXPECTED_LEN when shrinking G1_ALLOWLIST"
    );
    assert_eq!(
        G1_ALLOWLIST.iter().map(|(_, count, _)| *count).sum::<usize>(),
        G1_ALLOWLIST_EXPECTED_SPAWNS,
        "update G1_ALLOWLIST_EXPECTED_SPAWNS when shrinking G1_ALLOWLIST"
    );
    assert_eq!(
        G2_CLASSIFIED.len(),
        G2_CLASSIFIED_EXPECTED_LEN,
        "update G2_CLASSIFIED_EXPECTED_LEN when shrinking G2_CLASSIFIED"
    );
    assert_eq!(
        G2_CLASSIFIED
            .iter()
            .filter(|(_, _, class, _)| *class == SpawnClass::Ticketed)
            .count(),
        G2_TICKETED_EXPECTED_LEN,
        "update G2_TICKETED_EXPECTED_LEN when shrinking Ticketed entries in G2_CLASSIFIED"
    );
    assert_eq!(
        G3_ALLOWLIST.len(),
        G3_ALLOWLIST_EXPECTED_LEN,
        "update G3_ALLOWLIST_EXPECTED_LEN when shrinking G3_ALLOWLIST"
    );

    let root = workspace_root();
    let config = GuardConfig {
        g1_allowlist: G1_ALLOWLIST,
        g2_classified: G2_CLASSIFIED,
        g3_allowlist: G3_ALLOWLIST,
        check_registry: true,
    };
    if let Err(errors) = check_workspace_sources(&root, &config) {
        panic!("background_work_guard failed:\n{}", errors.join("\n"));
    }
}

#[test]
fn mutation_proof_real_session_rs_catches_private_gates_and_accepts_periodic_gate() {
    const REL: &str = "crates/horizon-ui/src/app/session.rs";
    let real_source = fs::read_to_string(workspace_root().join(REL)).expect("read real session.rs");

    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(temp.path(), REL, &real_source);
    let config = GuardConfig {
        g1_allowlist: &[(REL, 2, "unmigrated spawns in PR 2a")],
        g2_classified: &[],
        g3_allowlist: &[(
            REL,
            "panel_needs_dynamic_catalog_refresh",
            "launch-window discovery predicate",
        )],
        check_registry: false,
    };

    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("real session.rs private wall-clock gates must be reported by G3");
    let joined = err.join("\n");
    for fn_name in [
        "refresh_active_session_lease",
        "refresh_session_catalog_for_picker",
        "provider_refresh_is_due",
    ] {
        assert!(
            joined.contains(&format!("fn {fn_name} ")),
            "expected real session.rs private gate in {fn_name}, got:\n{joined}"
        );
    }

    let migrated = real_source
        .replace(
            "active_session\n            .last_lease_refresh\n            .is_some_and(|last_refresh| last_refresh.elapsed() < LEASE_REFRESH_INTERVAL)",
            "!active_session.lease_gate.due(&self.background, Instant::now(), LEASE_REFRESH_INTERVAL)",
        )
        .replace(
            "self\n            .session_catalog_refresh\n            .picker_times\n            .get(&kind)\n            .is_none_or(|last| last.elapsed() >= SESSION_CATALOG_REFRESH_INTERVAL)",
            "self.session_catalog_refresh.refresh_gate.due_since(&self.background, last, Instant::now(), SESSION_CATALOG_REFRESH_INTERVAL)",
        )
        .replace(
            "last_refresh.is_none_or(|last| last.elapsed() >= SESSION_CATALOG_REFRESH_INTERVAL)",
            "self.session_catalog_refresh.refresh_gate.due_since(&self.background, last_refresh, Instant::now(), SESSION_CATALOG_REFRESH_INTERVAL)",
        );
    assert_ne!(
        migrated, real_source,
        "mutation must rewrite all 3 real session.rs gates"
    );
    write_fixture_file(temp.path(), REL, &migrated);
    check_workspace_sources(temp.path(), &config)
        .expect("real session.rs must pass G3 once private gates become PeriodicGate");
}

#[test]
fn mutation_proof_real_lifecycle_rs_catches_private_gate_and_accepts_periodic_gate() {
    const REL: &str = "crates/horizon-ui/src/app/lifecycle.rs";
    let real_source = fs::read_to_string(workspace_root().join(REL)).expect("read real lifecycle.rs");

    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(temp.path(), REL, &real_source);
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[(REL, "finalize_frame", "live-panel idle output backoff")],
        check_registry: false,
    };

    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("real lifecycle.rs poll_config_reload_at private gate must be reported by G3");
    let joined = err.join("\n");
    assert!(
        joined.contains("fn poll_config_reload_at "),
        "expected poll_config_reload_at in G3 findings, got:\n{joined}"
    );

    let migrated = real_source.replace(
        "self\n            .config_last_check\n            .is_some_and(|t| now.saturating_duration_since(t) < CONFIG_RELOAD_CHECK_INTERVAL)",
        "!self.config_reload_gate.due(&self.background, now, CONFIG_RELOAD_CHECK_INTERVAL)",
    );
    assert_ne!(
        migrated, real_source,
        "mutation must rewrite poll_config_reload_at gate"
    );
    write_fixture_file(temp.path(), REL, &migrated);
    check_workspace_sources(temp.path(), &config)
        .expect("real lifecycle.rs must pass G3 once poll_config_reload_at uses PeriodicGate");
}

#[test]
fn mutation_proof_real_core_named_secrets_workbench_catches_private_gate_and_accepts_periodic_gate() {
    const REL: &str = "crates/horizon-core/src/named_secrets/workbench.rs";
    let real_source = fs::read_to_string(workspace_root().join(REL)).expect("read real workbench.rs");

    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(temp.path(), REL, &real_source);
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[(REL, 1, SpawnClass::Ticketed, "named secrets worker")],
        g3_allowlist: &[(REL, "wait_until_idle", "bounded test/shutdown wait")],
        check_registry: false,
    };

    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("real horizon-core named_secrets/workbench.rs private gate must be reported by G3");
    let joined = err.join("\n");
    assert!(
        joined.contains("fn refresh_if_stale "),
        "expected refresh_if_stale in G3 findings, got:\n{joined}"
    );

    let migrated = real_source.replace(
        "self\n            .asked_at\n            .is_none_or(|asked_at| asked_at.elapsed() >= REVALIDATE_AFTER)",
        "self.revalidate_gate.due_since(&self.background, self.asked_at, Instant::now(), REVALIDATE_AFTER)",
    );
    assert_ne!(migrated, real_source, "mutation must rewrite refresh_if_stale gate");
    write_fixture_file(temp.path(), REL, &migrated);
    check_workspace_sources(temp.path(), &config)
        .expect("real horizon-core workbench.rs must pass G3 once refresh_if_stale uses PeriodicGate");
}

#[test]
fn guard_rejects_split_helper_and_caller_g3_fixture() {
    const REL: &str = "crates/horizon-ui/src/app/split_starter.rs";
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(
        temp.path(),
        REL,
        r#"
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
"#,
    );

    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("split helper private time check must fail G3 even when ticket start is in another fn");
    let joined = err.join("\n");
    assert!(
        joined.contains("wall-clock gate without PeriodicGate") && joined.contains("fn provider_refresh_is_due "),
        "expected split helper finding on provider_refresh_is_due, got:\n{joined}"
    );

    write_fixture_file(
        temp.path(),
        REL,
        r#"
impl App {
    fn provider_refresh_is_due(&mut self) -> bool {
        self.refresh_gate.due(&self.background, Instant::now(), SESSION_CATALOG_REFRESH_INTERVAL)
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
"#,
    );
    check_workspace_sources(temp.path(), &config)
        .expect("split helper using PeriodicGate must pass G3 without allowlist");
}

#[test]
fn guard_rejects_next_due_comparison_without_elapsed_in_g3_fixture() {
    const REL: &str = "crates/horizon-ui/src/app/next_due_gate.rs";
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(
        temp.path(),
        REL,
        "fn poll_later(&mut self, now: Instant) {\n    if self.next_due.is_some_and(|at| now < at) {\n        return;\n    }\n    self.next_due = Some(now + CHECK_EVERY);\n}\n",
    );
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("now < next_due comparison without elapsed() must fail G3");
    let joined = err.join("\n");
    assert!(
        joined.contains("wall-clock gate without PeriodicGate") && joined.contains("fn poll_later "),
        "expected next_due comparison finding, got:\n{joined}"
    );
}

#[test]
fn guard_rejects_second_private_timer_in_function_already_using_periodic_gate() {
    const REL: &str = "crates/horizon-ui/src/app/cooccurrence_bypass.rs";
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(
        temp.path(),
        REL,
        "fn poll_both(&mut self, now: Instant) {\n    let _ = self.gate.due(&self.background, now, EVERY);\n    if self.other_last.elapsed() >= OTHER_INTERVAL {\n        self.start_other();\n    }\n}\n",
    );
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("PeriodicGate in same fn must not hide a second private wall-clock gate");
    assert!(err.join("\n").contains("fn poll_both "));
}

#[test]
fn guard_rejects_stale_g3_allowlist_entry() {
    const REL: &str = "crates/horizon-ui/src/app/clean_gate.rs";
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(
        temp.path(),
        REL,
        "fn poll_clean(&mut self, now: Instant) {\n    if self.gate.due(&self.background, now, EVERY) {}\n}\n",
    );
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[(REL, "poll_clean", "migrated to PeriodicGate")],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config).expect_err("stale G3_ALLOWLIST entry must fail the guard");
    assert!(err.join("\n").contains("stale G3_ALLOWLIST entry"));
}

#[test]
fn guard_rejects_private_gate_in_migrated_core_file_without_raw_spawns() {
    const REL: &str = "crates/horizon-core/src/migrated_worker.rs";
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(
        temp.path(),
        REL,
        "fn maybe_refresh(&mut self, bg: &BackgroundWork) {\n    if self.last.elapsed() >= REVALIDATE_AFTER {\n        let _t = bg.begin(WorkSource::NamedSecrets);\n    }\n}\n",
    );
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("migrated horizon-core file referencing BackgroundWork must stay G3-guarded");
    assert!(err.join("\n").contains("fn maybe_refresh "));
}

#[test]
fn guard_rejects_bare_spawn_in_g1_fixture() {
    const REL: &str = "crates/horizon-ui/src/app/rogue_worker.rs";
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(
        temp.path(),
        REL,
        "pub fn launch() {\n    let _ = std::thread::spawn(move || {});\n}\n",
    );
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("bare std::thread::spawn in scanned G1 path must fail the guard");
    assert!(err.join("\n").contains(&format!("{REL}:2")));
}

#[test]
fn guard_rejects_stale_allowlist_entry_when_spawn_is_removed() {
    const REL: &str = "crates/horizon-ui/src/app/migrated.rs";
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(temp.path(), REL, "pub fn launch() {}\n");
    let config = GuardConfig {
        g1_allowlist: &[(REL, 1, "already migrated")],
        g2_classified: &[],
        g3_allowlist: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config).expect_err("stale G1_ALLOWLIST entry must fail the guard");
    assert!(err.join("\n").contains(&format!("stale G1_ALLOWLIST entry {REL}")));
}

#[test]
fn guard_rejects_unclassified_core_spawn_in_g2_fixture() {
    const REL: &str = "crates/horizon-core/src/rogue_core.rs";
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(
        temp.path(),
        REL,
        "pub fn start() {\n    let _ = std::thread::Builder::new().spawn(|| {});\n}\n",
    );
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config).expect_err("unclassified horizon-core spawn must fail G2");
    let joined = err.join("\n");
    assert!(joined.contains(&format!("new thread in {REL}:2")) && joined.contains("classify it"));
}

#[test]
fn guard_rejects_unclassified_spawn_in_other_workspace_crate() {
    const REL: &str = "crates/horizon-conversation/src/rogue_crate_worker.rs";
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(
        temp.path(),
        REL,
        "pub fn start() {\n    let _ = std::thread::spawn(|| {});\n}\n",
    );
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("unclassified spawn in any crates/*/src crate must fail G2");
    assert!(err.join("\n").contains(&format!("new thread in {REL}:2")));
}

#[test]
fn guard_rejects_tokio_and_multiline_aliased_thread_spawns_in_g1() {
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(
        temp.path(),
        "crates/horizon-ui/src/app/tokio_rogue.rs",
        "pub fn start() {\n    let _ = tokio::task::spawn_blocking(|| {});\n}\n",
    );
    write_fixture_file(
        temp.path(),
        "crates/horizon-ui/src/app/multiline_use_rogue.rs",
        "use std::thread::{\n    spawn,\n};\npub fn start() {\n    let _ = spawn(|| {});\n}\n",
    );
    write_fixture_file(
        temp.path(),
        "crates/horizon-ui/src/app/alias_rogue.rs",
        "use std::thread as th;\npub fn start() {\n    let _ = th::spawn(|| {});\n}\n",
    );
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("tokio, multi-line thread imports, and aliased thread imports must fail G1");
    let joined = err.join("\n");
    for file in ["tokio_rogue.rs", "multiline_use_rogue.rs", "alias_rogue.rs"] {
        assert!(joined.contains(file), "expected {file} in G1 errors, got:\n{joined}");
    }
}

#[test]
fn guard_sees_spawn_and_time_gate_after_cfg_test_struct_field() {
    const REL: &str = "crates/horizon-ui/src/app/cfg_test_field.rs";
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(
        temp.path(),
        REL,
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
    );
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("comma-terminated #[cfg(test)] struct field must not hide following prod code");
    let joined = err.join("\n");
    assert!(
        joined.contains("new thread in") && joined.contains("fn hidden_after_field "),
        "expected both G1 and G3 findings after #[cfg(test)] field, got:\n{joined}"
    );
}

#[test]
fn guard_accepts_time_gated_start_using_periodic_gate() {
    const REL: &str = "crates/horizon-ui/src/app/gated_timer.rs";
    let temp = tempfile::tempdir().expect("tempdir");
    write_fixture_file(
        temp.path(),
        REL,
        "fn poll_later(&mut self, now: Instant) {\n    if !self.gate.due(&self.background, now, every) {\n        return;\n    }\n    let _t = self.background.begin(WorkSource::SettingsIo);\n}\n",
    );
    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_allowlist: &[],
        check_registry: false,
    };
    check_workspace_sources(temp.path(), &config).expect("PeriodicGate usage must pass G3");
}
