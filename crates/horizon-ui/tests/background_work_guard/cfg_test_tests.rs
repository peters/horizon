//! Fixtures and a real-tree sweep for the structure that the parser decides:
//! where a test-only node ends, which `cfg` is test-only, what a string, a
//! comment, a generic argument and a comparison is, and which file a `mod`
//! declaration names.
//!
//! The direction of each fixture is the same: production code after or
//! beside a test-only node must stay visible. A thread start and a private
//! timer mark the production code.

use std::collections::BTreeMap;
use std::fs;

use quote::ToTokens;

use super::parse::{self, NodeKind, Removed};
use super::tokens::{Position, flatten};
use crate::{FileScan, check_fixture, collect_workspace_crate_files, scan_source, workspace_root};

const UI: &str = "crates/horizon-ui/src/app/cfg_fixture.rs";

const SPAWN: &str = "std::thread::spawn(run)";
const TIMER: &str = "self.last_run.elapsed() >= RUN_INTERVAL";

fn findings(files: &[(&str, &str)]) -> String {
    check_fixture(files, &[], &[], &[]).err().unwrap_or_default()
}

fn has_spawn(findings: &str, site: &str) -> bool {
    findings
        .lines()
        .any(|line| line.starts_with("new thread in") && line.contains(&format!(" [{site}] ")))
}

fn has_timer(findings: &str, site: &str) -> bool {
    findings
        .lines()
        .any(|line| line.starts_with("wall-clock gate without PeriodicGate") && line.contains(&format!(" [{site}] ")))
}

/// Asserts that `source` gives exactly one thread finding and one timer
/// finding, both in `site`.
fn assert_production_is_visible(source: &str, site: &str) {
    let found = findings(&[(UI, source)]);
    assert!(
        has_spawn(&found, site) && has_timer(&found, site) && found.lines().count() == 2,
        "expected one thread finding and one timer finding in [{site}], got:\n{found}\nsource:\n{source}"
    );
}

/// The review finding, first input: `>>` in the turbofish of a test-only
/// field of a struct literal.
#[test]
fn production_fields_after_a_test_only_struct_literal_field_stay_visible() {
    let source = format!(
        "impl Worker {{\n    fn new(&self) -> Self {{\n        Self {{\n            #[cfg(test)]\n            \
         seen: HashMap::<u64, Vec<u8>>::new(),\n            worker: {SPAWN},\n            due: {TIMER},\n        }}\n    }}\n}}\n"
    );
    assert_production_is_visible(&source, "impl Worker / fn new");
}

/// The review finding, second input: `<` in the guard of a test-only match
/// arm.
#[test]
fn production_arms_after_a_test_only_match_arm_stay_visible() {
    let source = format!(
        "impl Worker {{\n    fn handle(&self, msg: Msg) {{\n        match msg {{\n            #[cfg(test)]\n            \
         Msg::Probe(n) if n < 3 => record(n),\n            Msg::Start => drop({SPAWN}),\n            \
         Msg::Tick => drop({TIMER}),\n        }}\n    }}\n}}\n"
    );
    assert_production_is_visible(&source, "impl Worker / fn handle");
}

#[test]
fn test_only_nodes_end_where_the_parser_says() {
    let production = format!("fn start(&self) {{\n    let _ = {SPAWN};\n    let _ = {TIMER};\n}}\n");
    let hidden = "let _ = std::thread::spawn(test_only); let _ = self.test_started.elapsed() >= TEST_INTERVAL;";
    let cases = [
        // An item with nested generics in its signature and its body.
        format!("#[cfg(test)]\nfn helper() -> Vec<Vec<u8>> {{ {hidden} Vec::new() }}\n{production}"),
        // A struct field, a tuple field and an enum variant with `>>` in the type.
        format!(
            "struct State {{\n    #[cfg(test)]\n    probe: Mutex<Option<Status>>,\n    live: bool,\n}}\n{production}"
        ),
        format!("struct Pair(#[cfg(test)] Mutex<Option<Status>>, bool);\n{production}"),
        format!("enum Msg {{\n    #[cfg(test)]\n    Probe(Vec<Vec<u8>>),\n    Start,\n}}\n{production}"),
        // An item of an impl, of a trait and of an extern block.
        format!(
            "impl State {{\n    #[cfg(test)]\n    fn probe(&self) -> Option<Vec<u8>> {{ {hidden} None }}\n}}\n{production}"
        ),
        format!(
            "trait Probe {{\n    #[cfg(test)]\n    fn probe(&self) -> Option<Vec<u8>> {{ {hidden} None }}\n}}\n{production}"
        ),
        format!("extern \"C\" {{\n    #[cfg(test)]\n    fn probe(count: usize) -> usize;\n}}\n{production}"),
        // A test-only inline module and a test-only `use`.
        format!("#[cfg(test)]\nmod probes {{\n    fn probe(&self) {{ {hidden} }}\n}}\n{production}"),
        format!("#[cfg(test)]\nuse std::collections::HashMap as Map;\n{production}"),
    ];
    for source in &cases {
        assert_production_is_visible(source, "fn start");
    }

    // Statements, a field of a struct pattern, and an expression statement,
    // in one function body.
    let in_body = format!(
        "fn start(&self, state: State) {{\n    #[cfg(test)]\n    let seen: Vec<Vec<u8>> = {{ {hidden} Vec::new() }};\n    \
         #[cfg(test)]\n    while seen.len() < 3 {{ {hidden} }}\n    #[cfg(test)]\n    record::<Vec<Vec<u8>>>(seen);\n    \
         let State {{\n        #[cfg(test)]\n        probe,\n        live,\n    }} = state;\n    \
         let _ = {SPAWN};\n    let _ = {TIMER};\n}}\n"
    );
    assert_production_is_visible(&in_body, "fn start");
}

#[test]
fn only_a_cfg_that_needs_test_removes_a_node() {
    let function =
        |attribute: &str| format!("{attribute}\nfn start(&self) {{\n    let _ = {SPAWN};\n    let _ = {TIMER};\n}}\n");

    for test_only in [
        "#[cfg(test)]",
        "#[cfg(all(test, unix))]",
        "#[cfg(all(unix, all(feature = \"x\", test)))]",
        "#[cfg(any(test, all(test, unix)))]",
        "#[inline]\n#[cfg(test)]\n#[allow(dead_code)]",
    ] {
        let found = findings(&[(UI, &function(test_only))]);
        assert!(found.is_empty(), "{test_only} is test-only, got:\n{found}");
    }

    for (production, cfg_name) in [
        ("#[cfg(not(test))]", "#[cfg(not(test))] "),
        ("#[cfg(any(test, feature = \"x\"))]", "#[cfg(any(test, feature = x))] "),
        ("#[cfg(all(not(test), unix))]", "#[cfg(all(not(test), unix))] "),
        ("#[cfg(any())]", "#[cfg(any())] "),
        ("#[cfg(feature = \"test\")]", "#[cfg(feature = test)] "),
        ("#[cfg_attr(test, allow(dead_code))]", ""),
        ("#[cfg_attr(test, cfg(test))]", ""),
        ("#[test_case]", ""),
    ] {
        assert_production_is_visible(&function(production), &format!("{cfg_name}fn start"));
    }
}

/// A test-only attribute in a position where the guard removes nothing: the
/// code is scanned as production code.
#[test]
fn test_only_attributes_in_other_positions_remove_nothing() {
    let cases = [
        // A call argument and a function parameter.
        format!(
            "fn start(&self, #[cfg(test)] probe: &Probe) {{\n    run(\n        #[cfg(test)]\n        {SPAWN},\n        {TIMER},\n    );\n}}\n"
        ),
        // The tokens of a macro invocation.
        format!(
            "fn start(&self) {{\n    let _ = vec![#[cfg(test)] {SPAWN}];\n    assert!(#[cfg(test)] {TIMER});\n}}\n"
        ),
        // An inner attribute for the complete file.
        format!("#![cfg(test)]\nfn start(&self) {{\n    let _ = {SPAWN};\n    let _ = {TIMER};\n}}\n"),
    ];
    for source in &cases {
        assert_production_is_visible(source, "fn start");
    }
}

#[test]
fn strings_and_comments_are_not_code() {
    let source = format!(
        "fn start(&self) {{\n    // std::thread::spawn(run); self.last_run.elapsed() >= RUN_INTERVAL\n    \
         /* std::thread::spawn(run); /* nested */ self.last_run.elapsed() >= RUN_INTERVAL */\n    \
         /// std::thread::spawn(run)\n    let text = \"std::thread::spawn(run) {{ #[cfg(test)]\";\n    \
         let raw = r#\"#[cfg(test)] }} \" std::thread::spawn(run) {{\"#;\n    let brace = '{{';\n    let quote = '\"';\n    \
         let _ = {SPAWN};\n    let _ = {TIMER};\n}}\n"
    );
    assert_production_is_visible(&source, "fn start");
}

#[test]
fn the_parser_decides_what_is_a_comparison() {
    // Generic arguments are not comparisons, also with time names in them.
    let generics = "fn start(&self, deadline: Option<Instant>) -> Result<Duration, Elapsed> {\n    \
                    let waits: Vec<Duration> = Vec::new();\n    let next_due = HashMap::<Instant, Vec<Duration>>::new();\n    \
                    let now = parse::<Instant>(deadline)?;\n    Ok(waits.into_iter().sum::<Duration>())\n}\n";
    let found = findings(&[(UI, generics)]);
    assert!(found.is_empty(), "generic arguments are not hits, got:\n{found}");

    // A comparison is a hit when its left side is a constant or a cast: the
    // token rule of the earlier scan read these as generic arguments.
    for comparison in [
        "(now - shown_at) + GATE_TIME_EPSILON_SECS < LOADING_MIN_VISIBLE_SECS",
        "MAX_WAIT < now - started_at",
        "elapsed_ms as u64 > deadline",
    ] {
        let source = format!("fn start(&self, now: f64) -> bool {{\n    {comparison}\n}}\n");
        let found = findings(&[(UI, &source)]);
        assert!(
            has_timer(&found, "fn start"),
            "`{comparison}` is a comparison, got:\n{found}"
        );
    }
}

#[test]
fn an_impl_header_with_braces_names_its_functions() {
    let source = format!(
        "impl Buffer<{{ SIZE }}> {{\n    fn poll(&self) {{\n        let _ = {SPAWN};\n        let _ = {TIMER};\n    }}\n}}\n"
    );
    assert_production_is_visible(&source, "impl Buffer<{SIZE}> / fn poll");
}

#[test]
fn a_test_path_file_is_scanned_when_a_production_mod_names_it() {
    const PARENT: &str = "crates/horizon-ui/src/app/worker.rs";
    const CHILD: &str = "crates/horizon-ui/src/app/worker/pool_tests.rs";
    const BY_PATH: &str = "crates/horizon-ui/src/app/worker/shared/test_support.rs";
    let child = format!("fn start(&self) {{\n    let _ = {SPAWN};\n    let _ = {TIMER};\n}}\n");

    // The file name says "test", but the module is production code.
    let found = findings(&[(PARENT, "mod pool_tests;\n"), (CHILD, &child)]);
    assert!(found.contains(&format!("new thread in {CHILD}:")), "{found}");
    assert!(found.contains(&format!("without PeriodicGate in {CHILD}:")), "{found}");

    let found = findings(&[(PARENT, "#[cfg(not(test))]\nmod pool_tests;\n"), (CHILD, &child)]);
    assert!(found.contains(&format!("new thread in {CHILD}:")), "{found}");

    let found = findings(&[
        (
            PARENT,
            "mod inner {\n    #[path = \"../shared/test_support.rs\"]\n    mod support;\n}\n",
        ),
        (BY_PATH, &child),
    ]);
    assert!(found.contains(&format!("new thread in {BY_PATH}:")), "{found}");

    // A test-only declaration keeps the file outside the scan.
    for declaration in [
        "#[cfg(test)]\nmod pool_tests;\n",
        "#[cfg(all(test, unix))]\nmod pool_tests;\n",
    ] {
        let found = findings(&[(PARENT, declaration), (CHILD, &child)]);
        assert!(found.is_empty(), "{declaration} is test-only, got:\n{found}");
    }

    // A test-only declaration of a file without a test path name does not
    // remove that file from the scan: its code is read as production code.
    let found = findings(&[
        (PARENT, "#[cfg(test)]\nmod helper;\n"),
        ("crates/horizon-ui/src/app/worker/helper.rs", &child),
    ]);
    assert!(
        found.contains("new thread in crates/horizon-ui/src/app/worker/helper.rs:"),
        "{found}"
    );
}

const PROBE: &str =
    "{ let _ = std::thread::spawn(|| {}); let _ = __GUARD_PROBE_STARTED.elapsed() >= __GUARD_PROBE_INTERVAL; 0 }";
const PROBE_SPAWN_HITS: usize = 1;
const PROBE_GATE_HITS: usize = 2;

struct Totals {
    spawn_hits: usize,
    gate_hits: usize,
}

fn totals(scan: &FileScan) -> Totals {
    Totals {
        spawn_hits: scan.sites.iter().map(|site| site.spawn_lines.len()).sum(),
        gate_hits: scan.sites.iter().map(|site| site.gate_hits.len()).sum(),
    }
}

fn byte_offset(source: &str, position: Position) -> usize {
    let (line, column) = position;
    let line_start: usize = source
        .split_inclusive('\n')
        .take(line.saturating_sub(1))
        .map(str::len)
        .sum();
    source[line_start..]
        .char_indices()
        .nth(column)
        .map_or(source.len(), |(offset, _)| line_start + offset)
}

/// The text of a probe after a removed node, and where to put it.
struct Probe {
    offset: usize,
    text: String,
    marker: Option<String>,
    has_hits: bool,
}

fn probe_after(source: &str, removed: &Removed, index: usize) -> Probe {
    let end = byte_offset(source, removed.end);
    let last = source[..end].chars().next_back().unwrap_or(' ');
    let name = format!("__guard_probe_{index}");
    let (body, marker, has_hits) = match removed.kind {
        NodeKind::Item | NodeKind::ImplItem | NodeKind::TraitItem => {
            (format!("fn {name}() {{ let _ = {PROBE}; }}"), Some(name), true)
        }
        NodeKind::Statement => (format!("let {name} = {PROBE};"), Some(name), true),
        NodeKind::Field => (format!("{name}: [u8; {PROBE}]"), Some(name), true),
        NodeKind::TupleField => (format!("[u8; {PROBE}]"), None, true),
        NodeKind::Variant => (format!("{name} = {PROBE}"), Some(name), true),
        NodeKind::Arm => (format!("{name} => {{ let _ = {PROBE}; }}"), Some(name), true),
        NodeKind::FieldValue => (format!("{name}: {PROBE}"), Some(name), true),
        // A pattern and an extern item cannot hold an expression: the marker
        // name alone must stay visible.
        NodeKind::FieldPattern => (format!("{name}: _"), Some(name), false),
        NodeKind::ForeignItem => (format!("fn {name}();"), Some(name), false),
    };
    let (offset, text) = match removed.kind {
        NodeKind::Item | NodeKind::ImplItem | NodeKind::TraitItem | NodeKind::ForeignItem => {
            (end, format!("\n{body}\n"))
        }
        NodeKind::Statement | NodeKind::Arm => {
            // A statement or an arm that does not end with `;`, `,` or `}`
            // needs a separator before the next one.
            let separator = match (removed.kind, last) {
                (_, ';' | ',' | '}') => "",
                (NodeKind::Statement, _) => ";",
                _ => ",",
            };
            (end, format!("{separator}\n{body}\n"))
        }
        NodeKind::Field | NodeKind::TupleField | NodeKind::Variant | NodeKind::FieldValue | NodeKind::FieldPattern => {
            let rest = &source[end..];
            let trimmed = rest.trim_start();
            if trimmed.starts_with(',') {
                (end + (rest.len() - trimmed.len()) + 1, format!(" {body},"))
            } else {
                (end, format!(", {body}"))
            }
        }
    };
    Probe {
        offset,
        text,
        marker,
        has_hits,
    }
}

/// Checks one real file and returns its failures.
fn sweep_file(
    rel: &str,
    source: &str,
    probes_by_kind: &mut BTreeMap<NodeKind, usize>,
    kept: &mut usize,
) -> Vec<String> {
    let mut failures = Vec::new();
    let base = match scan_source(source) {
        Ok(scan) => scan,
        Err(err) => return vec![format!("{rel} does not parse: {err}")],
    };

    // Each test-only attribute of the file is in a removed node, or it is
    // kept and its code is scanned as production code.
    for attribute in parse::test_only_attributes(source) {
        let removed = base
            .parsed
            .removed
            .iter()
            .any(|node| node.start <= attribute && attribute < node.end);
        let is_kept = base.parsed.kept_test_attributes.contains(&attribute);
        if removed == is_kept {
            failures.push(format!(
                "{rel}:{}:{}: test-only attribute is removed={removed} and kept={is_kept}",
                attribute.0, attribute.1
            ));
        }
    }
    *kept += base.parsed.kept_test_attributes.len();
    if base.parsed.removed.is_empty() {
        return failures;
    }

    let mut probes: Vec<Probe> = base
        .parsed
        .removed
        .iter()
        .enumerate()
        .map(|(index, removed)| {
            *probes_by_kind.entry(removed.kind).or_default() += 1;
            probe_after(source, removed, index)
        })
        .collect();
    probes.sort_by_key(|probe| std::cmp::Reverse(probe.offset));
    let mut mutated = source.to_owned();
    for probe in &probes {
        mutated.insert_str(probe.offset, &probe.text);
    }

    let scan = match scan_source(&mutated) {
        Ok(scan) => scan,
        Err(err) => {
            failures.push(format!("{rel}: the file with probes does not parse: {err}"));
            return failures;
        }
    };
    let with_hits = probes.iter().filter(|probe| probe.has_hits).count();
    let (before, after) = (totals(&base), totals(&scan));
    if after.spawn_hits != before.spawn_hits + with_hits * PROBE_SPAWN_HITS {
        failures.push(format!(
            "{rel}: {with_hits} thread probes, but the thread hits went from {} to {}",
            before.spawn_hits, after.spawn_hits
        ));
    }
    if after.gate_hits != before.gate_hits + with_hits * PROBE_GATE_HITS {
        failures.push(format!(
            "{rel}: {with_hits} timer probes, but the wall-clock hits went from {} to {}",
            before.gate_hits, after.gate_hits
        ));
    }
    if scan.parsed.removed.len() != base.parsed.removed.len() {
        failures.push(format!(
            "{rel}: the probes changed the number of removed nodes from {} to {}",
            base.parsed.removed.len(),
            scan.parsed.removed.len()
        ));
    }
    let production = flatten(scan.parsed.file.to_token_stream());
    for marker in probes.iter().filter_map(|probe| probe.marker.as_ref()) {
        if !production.iter().any(|token| token.text == *marker) {
            failures.push(format!("{rel}: probe {marker} is not in the production tokens"));
        }
    }
    failures
}

/// For each real scanned file: puts a thread start and a private timer after
/// each node that the guard removes as test-only, and proves that the scan
/// sees each of them. Thus no removal takes production code with it.
#[test]
fn real_tree_sweep_production_code_after_each_test_only_node_stays_visible() {
    let root = workspace_root();
    let files = collect_workspace_crate_files(&root);
    assert!(
        files.len() > 500,
        "the sweep must read the real tree: {} files",
        files.len()
    );

    let mut probes_by_kind: BTreeMap<NodeKind, usize> = BTreeMap::new();
    let mut kept = 0usize;
    let mut failures = Vec::new();
    for (rel, path) in &files {
        let source = fs::read_to_string(path).unwrap_or_else(|err| panic!("read {rel}: {err}"));
        failures.extend(sweep_file(rel, &source, &mut probes_by_kind, &mut kept));
    }

    let total: usize = probes_by_kind.values().sum();
    println!(
        "sweep: {} files, {total} probes after test-only nodes {probes_by_kind:?}, \
         {kept} test-only attributes kept as production code",
        files.len()
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(total > 500, "the real tree has many test-only nodes: {total}");
    for kind in [
        NodeKind::Item,
        NodeKind::Statement,
        NodeKind::Field,
        NodeKind::FieldValue,
    ] {
        assert!(
            probes_by_kind.contains_key(&kind),
            "no probe of kind {kind:?}: {probes_by_kind:?}"
        );
    }
}
