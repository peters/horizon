//! Fixtures for the identity of a site: one table row covers exactly one
//! function, with its exact hit count, in both directions.

use super::tables::SpawnClass;
use crate::check_fixture;

const UI: &str = "crates/horizon-ui/src/app/identity_fixture.rs";
const CORE: &str = "crates/horizon-core/src/identity_fixture.rs";

const TIMER: &str = "if self.last_run.elapsed() >= RUN_INTERVAL { self.run(); }";
const TIMER_HITS: usize = 2;
const GATE: &str = "if self.gate.due(&self.background, now, RUN_INTERVAL) { self.run(); }";

fn g3(source: &str, allowlist: &[(&str, usize)]) -> Result<(), String> {
    let entries: Vec<_> = allowlist
        .iter()
        .map(|(site, hits)| (UI, *site, *hits, "fixture reason"))
        .collect();
    check_fixture(&[(UI, source)], &[], &[], &entries)
}

fn g1(source: &str, allowlist: &[(&str, usize)]) -> Result<(), String> {
    let entries: Vec<_> = allowlist
        .iter()
        .map(|(site, hits)| (UI, *site, *hits, "fixture reason"))
        .collect();
    check_fixture(&[(UI, source)], &entries, &[], &[])
}

/// `true` when `err` reports `site` as a site with hits and no row.
fn reports_unlisted(err: &str, site: &str) -> bool {
    err.lines()
        .any(|line| line.contains("without PeriodicGate") && line.contains(&format!(" [{site}] ")))
}

fn reports_stale(err: &str, site: &str) -> bool {
    err.lines()
        .any(|line| line.starts_with("stale ") && line.contains(&format!(" [{site}] ")))
}

fn reports_changed(err: &str, site: &str) -> bool {
    err.lines()
        .any(|line| line.contains("count changed") && line.contains(&format!(" [{site}] ")))
}

/// The review finding: three `fn poll` in one file, one row.
#[test]
fn same_named_methods_in_two_impls_are_two_sites() {
    let source = |local: &str, remote: &str| {
        format!(
            "impl LocalDriver {{\n    fn poll(&mut self, now: Instant) {{ {local} }}\n}}\n\
             impl RemoteDriver {{\n    fn poll(&mut self, now: Instant) {{ {remote} }}\n}}\n"
        )
    };
    let row = [("impl LocalDriver / fn poll", TIMER_HITS)];

    g3(&source(TIMER, "self.forward();"), &row).expect("the listed poll alone must pass");

    let err = g3(&source(TIMER, TIMER), &row).expect_err("a timer in the other poll must not hide behind the row");
    assert!(reports_unlisted(&err, "impl RemoteDriver / fn poll"), "{err}");
    assert!(!err.contains("[impl LocalDriver / fn poll]"), "{err}");

    let err =
        g3(&source(GATE, TIMER), &row).expect_err("a migrated poll must make its row stale while another has a timer");
    assert!(reports_stale(&err, "impl LocalDriver / fn poll"), "{err}");
    assert!(reports_unlisted(&err, "impl RemoteDriver / fn poll"), "{err}");
}

#[test]
fn trait_impl_and_inherent_impl_are_two_sites() {
    let source = |inherent: &str, in_trait: &str| {
        format!(
            "impl Worker {{\n    fn update(&mut self, now: Instant) {{ {inherent} }}\n}}\n\
             impl Tick for Worker {{\n    fn update(&mut self, now: Instant) {{ {in_trait} }}\n}}\n\
             impl Drop for Worker {{\n    fn drop(&mut self) {{}}\n}}\n\
             impl Drop for Other {{\n    fn drop(&mut self) {{ {in_trait} }}\n}}\n"
        )
    };
    let rows = [
        ("impl Tick for Worker / fn update", TIMER_HITS),
        ("impl Drop for Other / fn drop", TIMER_HITS),
    ];
    g3(&source("self.forward();", TIMER), &rows).expect("the listed trait methods must pass");

    let err = g3(&source(TIMER, TIMER), &rows).expect_err("the inherent update is a different site");
    assert!(reports_unlisted(&err, "impl Worker / fn update"), "{err}");
}

#[test]
fn generic_impls_are_named_by_their_complete_header() {
    let source = |fast: &str, slow: &str, any: &str| {
        format!(
            "impl Queue<Fast> {{\n    fn new(now: Instant) -> Self {{ {fast} }}\n}}\n\
             impl Queue<Slow> {{\n    fn new(now: Instant) -> Self {{ {slow} }}\n}}\n\
             impl<T: Send + 'static> Queue<T> where T: Job {{\n    fn drain(&mut self) {{ {any} }}\n}}\n"
        )
    };
    let rows = [
        ("impl Queue<Slow> / fn new", TIMER_HITS),
        ("impl<T: Send + 'static> Queue<T> where T: Job / fn drain", TIMER_HITS),
    ];
    g3(&source("Self::default()", TIMER, TIMER), &rows).expect("the listed generic sites must pass");

    let err = g3(&source(TIMER, TIMER, TIMER), &rows).expect_err("Queue<Fast>::new is a different site");
    assert!(reports_unlisted(&err, "impl Queue<Fast> / fn new"), "{err}");
}

#[test]
fn nested_function_and_closure_belong_to_the_outermost_function() {
    let source = |nested: &str, closure: &str| {
        format!(
            "fn outer(state: &mut State, now: Instant) {{\n    fn poll(state: &mut State) {{ {nested} }}\n    \
             let check = |this: &mut State| {{ {closure} }};\n    poll(state);\n    check(state);\n}}\n"
        )
    };
    let timer = TIMER.replace("self", "state");

    g3(&source(&timer, "this.forward();"), &[("fn outer", TIMER_HITS)])
        .expect("a nested function counts for the outermost function");
    g3(&source(&timer, &timer), &[("fn outer", 2 * TIMER_HITS)]).expect("a closure counts for it too");

    let err = g3(&source(&timer, "this.forward();"), &[("fn poll", TIMER_HITS)])
        .expect_err("a nested function has no site of its own");
    assert!(reports_stale(&err, "fn poll"), "{err}");
    assert!(reports_unlisted(&err, "fn outer"), "{err}");

    let err = g3(&source(&timer, &timer), &[("fn outer", TIMER_HITS)])
        .expect_err("a new timer in a closure of a listed function changes its count");
    assert!(reports_changed(&err, "fn outer"), "{err}");
}

#[test]
fn free_function_method_module_and_trait_default_are_different_sites() {
    let source = |free: &str, method: &str, in_mod: &str, default: &str| {
        format!(
            "fn poll(this: &mut State, now: Instant) {{ {free} }}\n\
             impl State {{\n    fn poll(&mut self, now: Instant) {{ {method} }}\n}}\n\
             mod inner {{\n    fn poll(this: &mut State, now: Instant) {{ {in_mod} }}\n    \
             impl State {{\n        fn poll_inner(&mut self, now: Instant) {{ {in_mod} }}\n    }}\n}}\n\
             trait Poller {{\n    fn poll(&mut self, now: Instant) {{ {default} }}\n    fn stop(&mut self);\n}}\n"
        )
    };
    let quiet = "this.forward();";
    let timer = TIMER.replace("self", "this");

    g3(
        &source(&timer, "self.forward();", quiet, "self.forward();"),
        &[("fn poll", TIMER_HITS)],
    )
    .expect("the free function alone must pass");

    let err = g3(&source(&timer, TIMER, &timer, TIMER), &[("fn poll", TIMER_HITS)])
        .expect_err("each other poll is a different site");
    for site in [
        "impl State / fn poll",
        "mod inner / fn poll",
        "mod inner / impl State / fn poll_inner",
        "trait Poller / fn poll",
    ] {
        assert!(reports_unlisted(&err, site), "expected [{site}] in:\n{err}");
    }
    assert!(!err.contains(" [fn poll] "), "{err}");
}

#[test]
fn impl_blocks_with_one_header_share_one_scope() {
    let source = |first: &str, second: &str| {
        format!(
            "impl Worker {{\n    fn start(&mut self, now: Instant) {{ {first} }}\n}}\n\
             struct Between;\n\
             impl Worker {{\n    fn refresh(&mut self, now: Instant) {{ {second} }}\n}}\n"
        )
    };
    g3(
        &source("self.forward();", TIMER),
        &[("impl Worker / fn refresh", TIMER_HITS)],
    )
    .expect("a method of the second block has the same scope name");

    let err = g3(&source(TIMER, TIMER), &[("impl Worker / fn refresh", TIMER_HITS)])
        .expect_err("a method of the first block is a different site");
    assert!(reports_unlisted(&err, "impl Worker / fn start"), "{err}");
}

#[test]
fn hit_count_of_a_site_is_exact_in_both_directions() {
    let second = "if now.saturating_duration_since(self.other_started) >= OTHER_TIMEOUT { self.stop(); }";
    let both = format!("fn poll(&mut self, now: Instant) {{\n    {TIMER}\n    {second}\n}}\n");
    let one = format!("fn poll(&mut self, now: Instant) {{\n    {TIMER}\n}}\n");

    g3(&one, &[("fn poll", TIMER_HITS)]).expect("the exact count must pass");
    g3(&both, &[("fn poll", TIMER_HITS + 2)]).expect("the exact count of two timers must pass");

    let err = g3(&both, &[("fn poll", TIMER_HITS)])
        .expect_err("a second private timer beside a listed one must be a finding");
    assert!(reports_changed(&err, "fn poll"), "{err}");

    let err = g3(&one, &[("fn poll", TIMER_HITS + 2)])
        .expect_err("a row must not keep the count of a timer that was migrated");
    assert!(reports_changed(&err, "fn poll"), "{err}");
}

#[test]
fn cfg_attribute_is_part_of_the_site_name() {
    let source = |linux: &str, other: &str| {
        format!(
            "#[cfg(target_os = \"linux\")]\npub(crate) fn start(this: &mut State, now: Instant) {{ {linux} }}\n\
             #[cfg(not(target_os = \"linux\"))]\npub(crate) fn start(this: &mut State, now: Instant) {{ {other} }}\n\
             #[cfg(unix)]\nimpl State {{\n    #[inline]\n    #[cfg(feature = \"extra\")]\n    \
             pub const fn tick(&mut self, now: Instant) {{ {other} }}\n}}\n"
        )
    };
    let timer = TIMER.replace("self", "this");
    let rows = [("#[cfg(target_os = linux)] fn start", TIMER_HITS)];

    g3(&source(&timer, "this.forward();"), &rows).expect("the listed cfg variant must pass");

    let err = g3(&source(&timer, &timer), &rows).expect_err("the other cfg variant is a different site");
    assert!(
        reports_unlisted(&err, "#[cfg(not(target_os = linux))] fn start"),
        "{err}"
    );
    assert!(
        reports_unlisted(&err, "#[cfg(unix)] impl State / #[cfg(feature = extra)] fn tick"),
        "{err}"
    );
    assert!(!err.contains("share the site name"), "{err}");
}

#[test]
fn functions_that_share_a_site_name_are_refused() {
    const SHARED: &str = "#[cfg(unix)] mod platform / fn check";
    let source = |first: &str, second: &str| {
        format!(
            "#[cfg(unix)]\nmod platform {{\n    fn check(this: &mut State, now: Instant) {{ {first} }}\n}}\n\
             #[cfg(unix)]\nmod platform {{\n    fn check(this: &mut State, now: Instant) {{ {second} }}\n}}\n"
        )
    };
    let timer = TIMER.replace("self", "this");

    let err = g3(&source(&timer, "this.forward();"), &[(SHARED, TIMER_HITS)])
        .expect_err("a row must not cover two functions");
    assert!(
        err.contains(&format!("2 functions share the site name [{SHARED}]")),
        "{err}"
    );

    g3(&source("this.forward();", "this.forward();"), &[]).expect("functions without hits need no unique name");
}

#[test]
fn tokens_outside_a_function_and_macro_bodies_are_sites() {
    let outside = "static WARM: LazyLock<bool> = LazyLock::new(|| STARTED.elapsed() >= WARMUP_INTERVAL);\n";
    let err = g3(outside, &[]).expect_err("a timer in a static initializer must be a finding");
    assert!(reports_unlisted(&err, "<outside fn>"), "{err}");
    g3(outside, &[("<outside fn>", TIMER_HITS)]).expect("the outside site can have a row");

    let in_impl =
        "impl Worker {\n    const READY: fn(&Worker) -> bool = |this| this.started.elapsed() >= WARMUP_INTERVAL;\n}\n";
    let err = g3(in_impl, &[]).expect_err("a timer in an associated const must be a finding");
    assert!(reports_unlisted(&err, "impl Worker / <outside fn>"), "{err}");

    let in_macro = format!(
        "macro_rules! poll_all {{\n    ($this:expr) => {{\n        {}\n    }};\n}}\n",
        TIMER.replace("self", "$this")
    );
    let err = g3(&in_macro, &[]).expect_err("a timer in a macro body must be a finding");
    assert!(reports_unlisted(&err, "macro_rules! poll_all"), "{err}");
}

#[test]
fn spawn_rows_name_one_function_and_its_exact_count() {
    let source = |first: &str, second: &str| {
        format!(
            "impl Worker {{\n    fn start_reader(&self) {{ {first} }}\n    fn start_writer(&self) {{ {second} }}\n}}\n"
        )
    };
    let spawn = "let _ = std::thread::spawn(move || {});";
    let row = [("impl Worker / fn start_reader", 1)];

    g1(&source(spawn, ""), &row).expect("the listed function must pass");

    // The same file and the same number of thread starts: a file-and-count key passed this.
    let err = g1(&source("", spawn), &row).expect_err("a thread that moved to another function must be a finding");
    assert!(
        err.contains("stale G1_ALLOWLIST entry") && err.contains("[impl Worker / fn start_reader]"),
        "{err}"
    );
    assert!(
        err.contains("new thread in") && err.contains("[impl Worker / fn start_writer]"),
        "{err}"
    );

    let err = g1(&source(&format!("{spawn} {spawn}"), ""), &row)
        .expect_err("a second thread in a listed function must be a finding");
    assert!(
        err.contains("thread start count changed") && err.contains("lists 1, found 2"),
        "{err}"
    );
}

#[test]
fn imported_constructors_and_method_spawns_are_counted_at_each_use() {
    let imported = "use std::thread::{self as th, spawn};\nuse tokio::runtime::Runtime;\n\
                    fn start() {\n    spawn(|| {});\n    spawn(|| {});\n    th::Builder::new();\n    let _ = Runtime::new();\n}\n";
    g1(imported, &[("fn start", 4)]).expect("each use of an imported constructor is one hit");
    g1("use std::thread::spawn;\nfn start() {}\n", &[]).expect("an import without a use is not a hit");

    let scoped = |extra: &str| {
        format!(
            "fn fan_out(jobs: &[Job]) {{\n    std::thread::scope(|scope| {{\n        scope.spawn(|| run(&jobs[0]));\n        {extra}\n    }});\n}}\n"
        )
    };
    g1(&scoped(""), &[("fn fan_out", 2)]).expect("the scope and its thread are two hits");
    let err = g1(&scoped("scope.spawn(|| run(&jobs[1]));"), &[("fn fan_out", 2)])
        .expect_err("a second thread on a listed scope must be a finding");
    assert!(err.contains("lists 2, found 3"), "{err}");

    let handle = "impl Server {\n    fn accept(&self) {\n        self.runtime.spawn(async move {});\n    }\n}\n";
    let err = g1(handle, &[]).expect_err("a task on a stored runtime handle must be a finding");
    assert!(err.contains("[impl Server / fn accept]"), "{err}");

    let not_threads = "fn run(&self) -> io::Result<()> {\n    let _child = Command::new(\"true\").spawn()?;\n    \
                       self.background.spawn(WorkSource::Paste, \"paste\", |ticket| ticket.finish_quiet())\n}\n";
    g1(not_threads, &[]).expect("a child process and a registry start are not raw thread starts");
}

#[test]
fn imports_that_hide_thread_starts_are_refused() {
    let err =
        g1("use std::thread::*;\nfn start() {\n    spawn(|| {});\n}\n", &[]).expect_err("a glob import must fail");
    assert!(err.contains("glob import of `std::thread`"), "{err}");

    let err = g1("pub(crate) use std::thread::spawn as start_thread;\n", &[]).expect_err("a re-export must fail");
    assert!(err.contains("re-export of `std::thread::spawn`"), "{err}");

    let err = g1("pub use tokio::task;\n", &[]).expect_err("a module re-export must fail");
    assert!(err.contains("re-export of `tokio::task`"), "{err}");
}

#[test]
fn classified_rows_name_one_function_and_keep_g3_scope_by_file() {
    let source = |reader: &str, writer: &str, gate: &str| {
        format!(
            "impl Store {{\n    fn start_reader(&self) {{ {reader} }}\n    fn start_writer(&self) {{ {writer} }}\n    \
             fn refresh(&mut self, now: Instant) {{ {gate} }}\n}}\n"
        )
    };
    let spawn = "let _ = std::thread::Builder::new().spawn(move || {});";
    let rows = [(
        CORE,
        "impl Store / fn start_reader",
        2,
        SpawnClass::Ticketed,
        "fixture store worker",
    )];
    let check = |text: &str, gates: &[(&str, &str, usize, &str)]| check_fixture(&[(CORE, text)], &[], &rows, gates);

    check(&source(spawn, "", ""), &[]).expect("the classified function must pass");

    let err =
        check(&source("", spawn, ""), &[]).expect_err("a thread that moved to another function must be a finding");
    assert!(
        err.contains("stale G2_CLASSIFIED entry") && err.contains("[impl Store / fn start_writer]"),
        "{err}"
    );

    let err = check(&source(spawn, spawn, ""), &[]).expect_err("a second worker must not hide behind the row");
    assert!(
        err.contains("new thread in") && err.contains("[impl Store / fn start_writer]"),
        "{err}"
    );

    let err = check(&source(spawn, "", TIMER), &[]).expect_err("a file with a Ticketed site is in the G3 scope");
    assert!(reports_unlisted(&err, "impl Store / fn refresh"), "{err}");
    check(
        &source(spawn, "", TIMER),
        &[(CORE, "impl Store / fn refresh", TIMER_HITS, "fixture reason")],
    )
    .expect("the listed gate must pass");
}
