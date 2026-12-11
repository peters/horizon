//! Source guard enforcing the `BackgroundWork` rules (clauses G1, G2, G3).
//!
//! The guard parses each scanned file with `syn`. The parser decides the
//! structure: where each item, field, arm and statement ends, what a string,
//! a comment and a generic argument is, and which nodes are test-only
//! (`parse.rs`). The guard then reads the tokens of each parsed function body.
//!
//! The guard's claim: in each scanned file, each raw-spawn hit (G1, G2) and
//! each wall-clock hit (G3) belongs to exactly one site, and each site with a
//! hit has exactly one table row that states its exact hit count. A site is
//! `(file, site name)`; `sites.rs` defines the name (the `mod` / `trait` /
//! `impl` header chain, the `cfg` attributes and the outermost function, never
//! a line number). The guard fails when:
//!
//! - a site has hits and no row (a new thread or a new private timer);
//! - a row's count differs from the hits of its site, in either direction (a
//!   second timer beside a listed one, or one of two migrated);
//! - a row names a site without hits (a stale row);
//! - two rows name one site, a row has no reason, or a table length differs
//!   from its asserted length;
//! - two functions in one file share a site name and that site has hits;
//! - a `use` statement makes later thread starts invisible (a glob import or a
//!   re-export of a thread module or constructor);
//! - a file does not parse, or the parser keeps a part of it as plain tokens.
//!
//! A file with a test path name is in the scan when a production `mod`
//! declaration names it.
//!
//! Rules:
//!
//! - **G1:** raw-spawn hits in `crates/horizon-ui/src/app/**`, `dir_picker/**`,
//!   `conversation_view/image_cache/**`, and `G1_EXTRA_FILES` must match
//!   `G1_ALLOWLIST`.
//! - **G2:** raw-spawn hits in all other workspace crate files (`crates/*/src`,
//!   except the registry in `background_work.rs`, which must match
//!   `REGISTRY_SPAWN_SITES`) must match `G2_CLASSIFIED`, which also gives each
//!   site its class (`Ticketed`, `PanelOutput`, or `NotWindow`).
//! - **G3:** wall-clock hits in every guarded file (all G1 UI files, all
//!   `horizon-core` files with a `Ticketed` site, all `horizon-core` files
//!   that name `BackgroundWork`, `G3_EXTRA_CORE_FILES`, and
//!   `background_work.rs` outside `impl PeriodicGate`) must match
//!   `G3_ALLOWLIST`.
//!
//! `spawns.rs` and `wall_clock.rs` define what a hit is. The stated limits of
//! the guard are in `docs/architecture/ui-thread.md`.

mod background_work_guard {
    pub(crate) mod parse;
    pub(crate) mod sites;
    pub(crate) mod spawns;
    pub(crate) mod tables;
    pub(crate) mod tokens;
    pub(crate) mod wall_clock;

    mod cfg_test_tests;
    mod fixture_tests;
    mod identity_tests;
    mod real_tree_tests;
}

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use quote::ToTokens;

use background_work_guard::parse::{ModuleDeclaration, ParsedFile};
use background_work_guard::tables::{
    G1_ALLOWLIST, G1_ALLOWLIST_EXPECTED_HITS, G1_ALLOWLIST_EXPECTED_LEN, G1_EXTRA_FILES, G2_CLASSIFIED,
    G2_CLASSIFIED_EXPECTED_HITS, G2_CLASSIFIED_EXPECTED_LEN, G2_TICKETED_EXPECTED_LEN, G3_ALLOWLIST,
    G3_ALLOWLIST_EXPECTED_HITS, G3_ALLOWLIST_EXPECTED_LEN, G3_EXTRA_CORE_FILES, REGISTRY_FILE, REGISTRY_SPAWN_SITES,
    SpawnClass,
};
use background_work_guard::{parse, sites, spawns, tokens, wall_clock};

/// `(file, site, hits, reason)`
pub(crate) type SiteEntry<'a> = (&'a str, &'a str, usize, &'a str);
/// `(file, site, hits, class, reason)`
pub(crate) type ClassifiedEntry<'a> = (&'a str, &'a str, usize, SpawnClass, &'a str);

pub(crate) struct GuardConfig<'a> {
    pub(crate) g1_allowlist: &'a [SiteEntry<'a>],
    pub(crate) g2_classified: &'a [ClassifiedEntry<'a>],
    pub(crate) g3_allowlist: &'a [SiteEntry<'a>],
    pub(crate) check_registry: bool,
}

#[derive(Debug, Default)]
struct SiteHits {
    lines: Vec<usize>,
    definitions: usize,
    first_detail: &'static str,
}

type Found = BTreeMap<(String, String), SiteHits>;

#[derive(Debug, Default)]
struct Scan {
    g1: Found,
    g2: Found,
    g3: Found,
    registry: Option<BTreeMap<String, usize>>,
    refused: Vec<String>,
    files: usize,
    removed_test_nodes: usize,
    /// Test-only attributes in a position where the guard removes nothing.
    kept_test_attributes: Vec<String>,
    /// Files with a test path name that a production `mod` declaration names.
    test_path_files_in_production: Vec<String>,
}

struct Rule {
    table: &'static str,
    unlisted: &'static str,
    changed: &'static str,
    advice: &'static str,
}

const G1_RULE: Rule = Rule {
    table: "G1_ALLOWLIST",
    unlisted: "new thread",
    changed: "thread start count changed",
    advice: "start it with BackgroundWork::spawn or BackgroundWork::spawn_service, or update G1_ALLOWLIST",
};
const G2_RULE: Rule = Rule {
    table: "G2_CLASSIFIED",
    unlisted: "new thread",
    changed: "thread start count changed",
    advice: "start it with BackgroundWork::spawn, or classify it in G2_CLASSIFIED",
};
const G3_RULE: Rule = Rule {
    table: "G3_ALLOWLIST",
    unlisted: "wall-clock gate without PeriodicGate",
    changed: "wall-clock gate count changed",
    advice: "use PeriodicGate or update the reasoned entry in G3_ALLOWLIST",
};

pub(crate) fn workspace_root() -> PathBuf {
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

fn is_g3_guarded(rel: &str, names_background_work: bool, ticketed_files: &BTreeSet<&str>) -> bool {
    is_g1_path(rel)
        || rel == REGISTRY_FILE
        || ticketed_files.contains(rel)
        || (rel.starts_with("crates/horizon-core/src/") && names_background_work)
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

/// The files of the scan by path: each `crates/*/src` file without a test
/// path name.
pub(crate) fn collect_workspace_crate_files(root: &Path) -> Vec<(String, PathBuf)> {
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

/// The hits of one site of one file.
#[derive(Debug)]
pub(crate) struct ScannedSite {
    pub(crate) name: String,
    pub(crate) definitions: usize,
    pub(crate) in_periodic_gate_impl: bool,
    pub(crate) spawn_lines: Vec<usize>,
    pub(crate) gate_hits: Vec<wall_clock::Hit>,
}

/// All that the guard reads from one source file.
pub(crate) struct FileScan {
    pub(crate) parsed: ParsedFile,
    pub(crate) sites: Vec<ScannedSite>,
    pub(crate) names_background_work: bool,
    /// `(line, message)` for each construct that the guard refuses.
    pub(crate) refused: Vec<(usize, String)>,
}

/// Parses one source file and finds the hits of each site. An `Err` means
/// that the file does not parse.
pub(crate) fn scan_source(source: &str) -> Result<FileScan, String> {
    let parsed = parse::parse_production(source)?;
    let imports = spawns::collect_imports(&parsed.uses);
    let mut refused = imports.refused.clone();
    for line in &parsed.verbatim_lines {
        refused.push((
            *line,
            String::from("the parser kept this syntax as plain tokens, so the scan cannot read its structure"),
        ));
    }
    let names_background_work = tokens::names_background_work(&tokens::flatten(parsed.file.to_token_stream()))
        || parsed
            .uses
            .iter()
            .any(|item_use| tokens::names_background_work(&tokens::flatten(item_use.to_token_stream())));
    let sites = sites::split_sites(&parsed)
        .into_iter()
        .map(|site| ScannedSite {
            spawn_lines: spawns::raw_spawn_hits(&site.tokens, &imports),
            gate_hits: wall_clock::wall_clock_hits(&site.tokens, &parsed.angles),
            name: site.name,
            definitions: site.definitions,
            in_periodic_gate_impl: site.in_periodic_gate_impl,
        })
        .collect();
    Ok(FileScan {
        parsed,
        sites,
        names_background_work,
        refused,
    })
}

fn normalize(path: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                parts.pop();
            }
            std::path::Component::CurDir => {}
            other => parts.push(other.as_os_str().to_string_lossy().into_owned()),
        }
    }
    parts.join("/")
}

/// The files that `mod name;` in the file `rel` can name.
fn module_file_candidates(rel: &str, declaration: &ModuleDeclaration) -> Vec<String> {
    let path = Path::new(rel);
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    let mut dir = if matches!(stem, "mod" | "lib" | "main") {
        parent.to_path_buf()
    } else {
        parent.join(stem)
    };
    if let Some(explicit) = &declaration.path_attribute {
        let base = if declaration.inline_parents.is_empty() {
            parent.to_path_buf()
        } else {
            declaration.inline_parents.iter().fold(dir, |dir, name| dir.join(name))
        };
        return vec![normalize(&base.join(explicit))];
    }
    for name in &declaration.inline_parents {
        dir = dir.join(name);
    }
    vec![
        normalize(&dir.join(format!("{}.rs", declaration.name))),
        normalize(&dir.join(&declaration.name).join("mod.rs")),
    ]
}

fn scan_workspace(root: &Path, ticketed_files: &BTreeSet<&str>) -> Scan {
    let mut scan = Scan::default();
    let mut queue: Vec<String> = collect_workspace_crate_files(root)
        .into_iter()
        .map(|(rel, _)| rel)
        .collect();
    let mut queued: BTreeSet<String> = queue.iter().cloned().collect();
    let mut next = 0usize;

    while next < queue.len() {
        let rel = queue[next].clone();
        next += 1;
        let source = fs::read_to_string(root.join(&rel)).unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
        let file = match scan_source(&source) {
            Ok(file) => file,
            Err(message) => {
                scan.refused.push(format!(
                    "{rel}: the file does not parse, so the scan cannot read it: {message}"
                ));
                continue;
            }
        };
        scan.files += 1;
        scan.removed_test_nodes += file.parsed.removed.len();
        for (line, column) in &file.parsed.kept_test_attributes {
            scan.kept_test_attributes.push(format!("{rel}:{line}:{column}"));
        }
        for (line, message) in &file.refused {
            scan.refused.push(format!("{rel}:{line}: {message}"));
        }
        // A file with a test path name is outside the scan only when no
        // production `mod` declaration names it.
        for declaration in &file.parsed.modules {
            for candidate in module_file_candidates(&rel, declaration) {
                if is_test_path(&candidate) && root.join(&candidate).is_file() && queued.insert(candidate.clone()) {
                    scan.test_path_files_in_production.push(candidate.clone());
                    queue.push(candidate);
                }
            }
        }

        let g3_guarded = is_g3_guarded(&rel, file.names_background_work, ticketed_files);
        let is_registry = rel == REGISTRY_FILE;
        if is_registry {
            scan.registry.get_or_insert_with(BTreeMap::new);
        }
        for site in file.sites {
            let key = (rel.clone(), site.name.clone());
            if !site.spawn_lines.is_empty() {
                if is_registry {
                    scan.registry
                        .get_or_insert_with(BTreeMap::new)
                        .insert(site.name.clone(), site.spawn_lines.len());
                } else {
                    let found = if is_g1_path(&rel) { &mut scan.g1 } else { &mut scan.g2 };
                    found.insert(
                        key.clone(),
                        SiteHits {
                            lines: site.spawn_lines,
                            definitions: site.definitions,
                            first_detail: "raw spawn",
                        },
                    );
                }
            }
            if g3_guarded
                && !(is_registry && site.in_periodic_gate_impl)
                && let Some(first) = site.gate_hits.first()
            {
                scan.g3.insert(
                    key,
                    SiteHits {
                        lines: site.gate_hits.iter().map(|hit| hit.line).collect(),
                        definitions: site.definitions,
                        first_detail: first.detail,
                    },
                );
            }
        }
    }
    scan
}

fn validate_table(rule: &Rule, entries: &[SiteEntry<'_>], errors: &mut Vec<String>) {
    let mut seen = BTreeSet::new();
    for (file, site, hits, reason) in entries {
        if reason.trim().is_empty() {
            errors.push(format!("empty reason in {} entry {file} [{site}]", rule.table));
        }
        if *hits == 0 {
            errors.push(format!("zero hit count in {} entry {file} [{site}]", rule.table));
        }
        if !seen.insert((*file, *site)) {
            errors.push(format!("duplicate {} entry {file} [{site}]", rule.table));
        }
    }
}

fn compare(rule: &Rule, found: &Found, entries: &[SiteEntry<'_>], errors: &mut Vec<String>) {
    validate_table(rule, entries, errors);
    let listed: BTreeMap<(&str, &str), usize> = entries
        .iter()
        .map(|(file, site, hits, _)| ((*file, *site), *hits))
        .collect();

    for ((rel, site), hits) in found {
        let count = hits.lines.len();
        if hits.definitions > 1 {
            errors.push(format!(
                "{} functions share the site name [{site}] in {rel}: the guard cannot tell them apart; \
                 give them different names or different cfg attributes",
                hits.definitions
            ));
        }
        match listed.get(&(rel.as_str(), site.as_str())) {
            Some(&expected) if expected == count => {}
            Some(&expected) => errors.push(format!(
                "{} in {rel} [{site}] (lines {:?}): {} lists {expected}, found {count}: {}",
                rule.changed, hits.lines, rule.table, rule.advice
            )),
            None => errors.push(format!(
                "{} in {rel}:{} [{site}] ({count} hit(s), lines {:?}, first match: {}): {}",
                rule.unlisted, hits.lines[0], hits.lines, hits.first_detail, rule.advice
            )),
        }
    }
    for (file, site, expected, _) in entries {
        if !found.contains_key(&((*file).to_owned(), (*site).to_owned())) {
            errors.push(format!(
                "stale {} entry {file} [{site}] (lists {expected}, found 0): remove it from tables.rs",
                rule.table
            ));
        }
    }
}

fn compare_registry(registry: Option<&BTreeMap<String, usize>>, errors: &mut Vec<String>) {
    let Some(found) = registry else {
        errors.push(format!("missing registry file {REGISTRY_FILE}"));
        return;
    };
    let expected: BTreeMap<String, usize> = REGISTRY_SPAWN_SITES
        .iter()
        .map(|(site, hits)| ((*site).to_owned(), *hits))
        .collect();
    if *found != expected {
        errors.push(format!(
            "registry thread starts in {REGISTRY_FILE} differ from REGISTRY_SPAWN_SITES: expected {expected:?}, found {found:?}"
        ));
    }
}

pub(crate) fn check_workspace_sources(root: &Path, config: &GuardConfig<'_>) -> Result<(), Vec<String>> {
    let ticketed_files: BTreeSet<&str> = config
        .g2_classified
        .iter()
        .filter(|(_, _, _, class, _)| *class == SpawnClass::Ticketed)
        .map(|(file, _, _, _, _)| *file)
        .collect();
    let scan = scan_workspace(root, &ticketed_files);
    let g2_entries: Vec<SiteEntry<'_>> = config
        .g2_classified
        .iter()
        .map(|(file, site, hits, _, reason)| (*file, *site, *hits, *reason))
        .collect();

    let mut errors = scan.refused.clone();
    if config.check_registry {
        compare_registry(scan.registry.as_ref(), &mut errors);
    }
    compare(&G1_RULE, &scan.g1, config.g1_allowlist, &mut errors);
    compare(&G2_RULE, &scan.g2, &g2_entries, &mut errors);
    compare(&G3_RULE, &scan.g3, config.g3_allowlist, &mut errors);

    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

pub(crate) fn write_fixture_file(root: &Path, rel: &str, content: &str) {
    let target = root.join(rel);
    fs::create_dir_all(target.parent().expect("fixture parent")).expect("mkdir fixture");
    fs::write(&target, content).expect("write fixture");
}

fn real_ticketed_files() -> BTreeSet<&'static str> {
    G2_CLASSIFIED
        .iter()
        .filter(|(_, _, _, class, _)| *class == SpawnClass::Ticketed)
        .map(|(file, _, _, _, _)| *file)
        .collect()
}

#[test]
fn workspace_obeys_background_work_spawn_and_gate_guard() {
    assert_eq!(
        G1_ALLOWLIST.len(),
        G1_ALLOWLIST_EXPECTED_LEN,
        "update G1_ALLOWLIST_EXPECTED_LEN when shrinking G1_ALLOWLIST"
    );
    assert_eq!(
        G1_ALLOWLIST.iter().map(|(_, _, hits, _)| *hits).sum::<usize>(),
        G1_ALLOWLIST_EXPECTED_HITS,
        "update G1_ALLOWLIST_EXPECTED_HITS when shrinking G1_ALLOWLIST"
    );
    assert_eq!(
        G2_CLASSIFIED.len(),
        G2_CLASSIFIED_EXPECTED_LEN,
        "update G2_CLASSIFIED_EXPECTED_LEN when shrinking G2_CLASSIFIED"
    );
    assert_eq!(
        G2_CLASSIFIED.iter().map(|(_, _, hits, _, _)| *hits).sum::<usize>(),
        G2_CLASSIFIED_EXPECTED_HITS,
        "update G2_CLASSIFIED_EXPECTED_HITS when shrinking G2_CLASSIFIED"
    );
    assert_eq!(
        G2_CLASSIFIED
            .iter()
            .filter(|(_, _, _, class, _)| *class == SpawnClass::Ticketed)
            .count(),
        G2_TICKETED_EXPECTED_LEN,
        "update G2_TICKETED_EXPECTED_LEN when shrinking Ticketed entries in G2_CLASSIFIED"
    );
    assert_eq!(
        G3_ALLOWLIST.len(),
        G3_ALLOWLIST_EXPECTED_LEN,
        "update G3_ALLOWLIST_EXPECTED_LEN when shrinking G3_ALLOWLIST"
    );
    assert_eq!(
        G3_ALLOWLIST.iter().map(|(_, _, hits, _)| *hits).sum::<usize>(),
        G3_ALLOWLIST_EXPECTED_HITS,
        "update G3_ALLOWLIST_EXPECTED_HITS when shrinking G3_ALLOWLIST"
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

/// Prints every site with hits in the real tree as tab-separated rows
/// (`rule`, `file`, `site`, `hits`, `lines`, `first match`). Use it to
/// write or check table rows:
/// `cargo test -p horizon-ui --test background_work_guard -- --ignored --nocapture dump_real_tree_sites`
#[test]
#[ignore = "prints the source data of the tables; it checks nothing"]
fn dump_real_tree_sites() {
    let scan = scan_workspace(&workspace_root(), &real_ticketed_files());
    for (rule, found) in [("G1", &scan.g1), ("G2", &scan.g2), ("G3", &scan.g3)] {
        for ((rel, site), hits) in found {
            println!(
                "{rule}\t{rel}\t{site}\t{}\t{:?}\t{}\tdefinitions={}",
                hits.lines.len(),
                hits.lines,
                hits.first_detail,
                hits.definitions
            );
        }
    }
    for (site, hits) in scan.registry.iter().flatten() {
        println!("REGISTRY\t{REGISTRY_FILE}\t{site}\t{hits}");
    }
    for refused in &scan.refused {
        println!("REFUSED\t{refused}");
    }
    for kept in &scan.kept_test_attributes {
        println!("KEPT_TEST_ATTRIBUTE\t{kept}");
    }
    for file in &scan.test_path_files_in_production {
        println!("TEST_PATH_FILE_IN_PRODUCTION\t{file}");
    }
    println!(
        "SUMMARY\tfiles={}\tremoved_test_nodes={}",
        scan.files, scan.removed_test_nodes
    );
}

/// Writes `files` into an empty tree, runs the guard on it with the given
/// tables, and returns the joined findings.
pub(crate) fn check_fixture(
    files: &[(&str, &str)],
    g1_allowlist: &[SiteEntry<'_>],
    g2_classified: &[ClassifiedEntry<'_>],
    g3_allowlist: &[SiteEntry<'_>],
) -> Result<(), String> {
    let temp = tempfile::tempdir().expect("tempdir");
    for (rel, content) in files {
        write_fixture_file(temp.path(), rel, content);
    }
    let config = GuardConfig {
        g1_allowlist,
        g2_classified,
        g3_allowlist,
        check_registry: false,
    };
    check_workspace_sources(temp.path(), &config).map_err(|errors| errors.join("\n"))
}
