//! Source-scan guard enforcing the `BackgroundWork` rules (clauses G1, G2, G3).
//!
//! - **G1:** No raw `thread::spawn`, `thread::Builder`, or `thread::scope` in
//!   `crates/horizon-ui/src/app/**` and app-owned UI modules (`clipboard_image.rs`,
//!   `pasted_path_check.rs`, `primary_selection.rs`, `dir_picker/**`,
//!   `device_widget/recording.rs`). Unmigrated sites live in `G1_ALLOWLIST` with
//!   exact counts so additions fail immediately and completed migrations cannot
//!   leave stale entries.
//! - **G2:** Every spawn site in `crates/horizon-core/src/**` (except the
//!   registry in `background_work.rs`) and remaining `crates/horizon-ui/src/**`
//!   files must appear in `G2_CLASSIFIED` with its exact count and class
//!   (`Ticketed`, `PanelOutput`, or `NotWindow`).
//! - **G3:** In G1 files, any function that starts ticketed work alongside a
//!   private wall-clock check (`elapsed()`, `duration_since(`, or
//!   `saturating_duration_since(`) must use `PeriodicGate` (`.due(`,
//!   `.due_since(`, or `.is_due(`), unless listed in `G3_EXCEPTIONS`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnClass {
    Ticketed,
    PanelOutput,
    NotWindow,
}

const REGISTRY_FILE: &str = "crates/horizon-core/src/background_work.rs";
const REGISTRY_EXPECTED_SPAWNS: usize = 1;

const G1_EXTRA_FILES: &[&str] = &[
    "crates/horizon-ui/src/clipboard_image.rs",
    "crates/horizon-ui/src/device_widget/recording.rs",
    "crates/horizon-ui/src/pasted_path_check.rs",
    "crates/horizon-ui/src/primary_selection.rs",
];

const G1_ALLOWLIST: &[(&str, usize, &str)] = &[
    (
        "crates/horizon-ui/src/app/attention/worker.rs",
        1,
        "agent attention ledger worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/browser_host_io.rs",
        1,
        "browser coordination worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/casting/mod.rs",
        2,
        "Linux casting pairing and discovery threads (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/casting/scaling.rs",
        1,
        "Linux casting frame scaler worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/conversation_composer.rs",
        1,
        "composer attachment validation worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/device_request_pump.rs",
        1,
        "native event-loop device request pump (not started on idle boards; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/keep_running.rs",
        1,
        "window-wake file claim worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/machine_watch.rs",
        1,
        "machine-watch reconcile worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/panels/remote_conversation_images.rs",
        1,
        "sync mirror conversation image worker (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/panels/session_deletion.rs",
        1,
        "saved session deletion worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/reconnect.rs",
        1,
        "interactive SSH reconnect probe (not started on idle boards; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/remote_hosts.rs",
        1,
        "remote host catalog discovery worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/session.rs",
        2,
        "startup bootstrap and session catalog refresh workers (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/session_pickup.rs",
        1,
        "agent session pickup reader (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/settings_io.rs",
        1,
        "settings store save/reload worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/app/ssh_upload/worker.rs",
        3,
        "interactive SSH file upload worker threads (not started on idle boards; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync.rs",
        1,
        "Device Sync controller thread (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/actions/model_switch.rs",
        2,
        "Device Sync remote model switch action workers (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/away_ctrl.rs",
        1,
        "Device Sync away saved-home probe (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/file_open.rs",
        2,
        "Device Sync remote file preview workers (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/app/sync/file_upload.rs",
        1,
        "Device Sync remote file upload worker (sync subsystem; PR 3)",
    ),
    (
        "crates/horizon-ui/src/clipboard_image.rs",
        1,
        "clipboard image PNG writer (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/device_widget/recording.rs",
        2,
        "VNC device recording encoder threads (only active while recording; PR 3)",
    ),
    (
        "crates/horizon-ui/src/dir_picker/clone_step_driver.rs",
        1,
        "interactive repository clone driver (only when cloning in picker; PR 3)",
    ),
    (
        "crates/horizon-ui/src/dir_picker/github.rs",
        2,
        "GitHub picker status and suggested-root workers (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/dir_picker/local.rs",
        1,
        "interactive local folder candidate scan (only when picker opens; PR 3)",
    ),
    (
        "crates/horizon-ui/src/pasted_path_check.rs",
        1,
        "pasted path file-existence worker (pending worker migration)",
    ),
    (
        "crates/horizon-ui/src/primary_selection.rs",
        2,
        "Linux primary selection reader and owner threads (pending worker migration)",
    ),
];

const G2_CLASSIFIED: &[(&str, usize, SpawnClass, &str)] = &[
    // horizon-ui outside G1 (all NotWindow: native event loop, CLI daemon, opt-in profiler)
    (
        "crates/horizon-ui/src/desktop_profile.rs",
        1,
        SpawnClass::NotWindow,
        "opt-in UI profile file writer",
    ),
    (
        "crates/horizon-ui/src/home_cli/daemon.rs",
        1,
        SpawnClass::NotWindow,
        "headless home daemon signal watcher",
    ),
    (
        "crates/horizon-ui/src/home_cli/ipc.rs",
        1,
        SpawnClass::NotWindow,
        "headless home Unix control socket accept loop",
    ),
    (
        "crates/horizon-ui/src/native_app/pinch.rs",
        1,
        SpawnClass::NotWindow,
        "X11 trackpad pinch input reader",
    ),
    (
        "crates/horizon-ui/src/native_app/signal.rs",
        1,
        SpawnClass::NotWindow,
        "desktop termination signal watcher",
    ),
    (
        "crates/horizon-ui/src/native_app/transfer.rs",
        1,
        SpawnClass::NotWindow,
        "native window drag-drop file transfer pool",
    ),
    // horizon-core: window-owned workers (Ticketed; pending worker migration)
    (
        "crates/horizon-core/src/browser/file_chooser.rs",
        1,
        SpawnClass::Ticketed,
        "file chooser directory listing worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/browser/remote_usage.rs",
        1,
        SpawnClass::Ticketed,
        "remote browser provider usage worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/conversation_assets/worker.rs",
        1,
        SpawnClass::Ticketed,
        "conversation image probe/decode worker (pending worker migration)",
    ),
    (
        "crates/horizon-core/src/dir_search.rs",
        1,
        SpawnClass::Ticketed,
        "directory search lookup worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/dir_search/checkouts.rs",
        1,
        SpawnClass::Ticketed,
        "local checkout cache scan worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/named_secrets/workbench.rs",
        1,
        SpawnClass::Ticketed,
        "named secrets vault worker (pending worker migration)",
    ),
    (
        "crates/horizon-core/src/panel/conversation/find_worker.rs",
        1,
        SpawnClass::Ticketed,
        "conversation find worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/panel/conversation/worker.rs",
        1,
        SpawnClass::Ticketed,
        "conversation document builder worker (pending worker migration)",
    ),
    (
        "crates/horizon-core/src/recent_folders/worker.rs",
        1,
        SpawnClass::Ticketed,
        "recent folders persistence worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/remote_browser_credential/workbench.rs",
        1,
        SpawnClass::Ticketed,
        "OS credential store workbench worker (pending worker migration)",
    ),
    (
        "crates/horizon-core/src/repo_clone/child.rs",
        1,
        SpawnClass::Ticketed,
        "repository clone child output reader (PR 3)",
    ),
    (
        "crates/horizon-core/src/repo_clone/github.rs",
        3,
        SpawnClass::Ticketed,
        "GitHub CLI status and repo-list workers (PR 3)",
    ),
    (
        "crates/horizon-core/src/repo_clone/job.rs",
        2,
        SpawnClass::Ticketed,
        "repository clone job and stderr reader (PR 3)",
    ),
    (
        "crates/horizon-core/src/session_store/writer.rs",
        1,
        SpawnClass::Ticketed,
        "durable session store writer thread (pending worker migration)",
    ),
    (
        "crates/horizon-core/src/sync/agent_models.rs",
        1,
        SpawnClass::Ticketed,
        "agent model catalog refresh worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/conversation/pictures/worker.rs",
        1,
        SpawnClass::Ticketed,
        "sync conversation picture worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/device_video/library.rs",
        1,
        SpawnClass::Ticketed,
        "OpenH264 codec download worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/discover.rs",
        2,
        SpawnClass::Ticketed,
        "tailnet home discovery worker and pipe readers (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/discover/probe.rs",
        2,
        SpawnClass::Ticketed,
        "concurrent sync probe workers (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/folder_list.rs",
        1,
        SpawnClass::Ticketed,
        "sync remote folder list worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/panel_file_worker.rs",
        1,
        SpawnClass::Ticketed,
        "sync panel file read worker (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/panel_upload_client.rs",
        1,
        SpawnClass::Ticketed,
        "sync panel upload chunk reader (PR 3)",
    ),
    (
        "crates/horizon-core/src/sync/repo_clone_node.rs",
        2,
        SpawnClass::Ticketed,
        "sync remote repo clone probe workers (PR 3)",
    ),
    // horizon-core: PanelOutput (PTY lifecycle, panel holder, remote browser views)
    (
        "crates/horizon-core/src/board.rs",
        1,
        SpawnClass::PanelOutput,
        "panel launch work-store handoff probe",
    ),
    (
        "crates/horizon-core/src/board/shutdown.rs",
        1,
        SpawnClass::PanelOutput,
        "forced browser shutdown thread during exit",
    ),
    (
        "crates/horizon-core/src/browser/remote_host/client.rs",
        1,
        SpawnClass::PanelOutput,
        "remote browser host stdio reader",
    ),
    (
        "crates/horizon-core/src/browser/remote_host/view.rs",
        2,
        SpawnClass::PanelOutput,
        "remote browser frame pump and shutdown grace thread",
    ),
    (
        "crates/horizon-core/src/panel/spawn/start.rs",
        1,
        SpawnClass::PanelOutput,
        "aborted panel start holder cleanup",
    ),
    (
        "crates/horizon-core/src/panel/termination.rs",
        1,
        SpawnClass::PanelOutput,
        "panel PTY exit watchdog",
    ),
    (
        "crates/horizon-core/src/panel_holder/mod.rs",
        2,
        SpawnClass::PanelOutput,
        "panel holder child reap and test server threads",
    ),
    (
        "crates/horizon-core/src/panel_holder/serve.rs",
        6,
        SpawnClass::PanelOutput,
        "panel holder daemon accept, child, reader, and input threads",
    ),
    (
        "crates/horizon-core/src/terminal/lifecycle.rs",
        6,
        SpawnClass::PanelOutput,
        "terminal PTY event-loop teardown and async join helpers",
    ),
    // horizon-core: NotWindow (infrastructure, sync daemons, notifications, SSH forwarders)
    (
        "crates/horizon-core/src/config/sync/identity.rs",
        1,
        SpawnClass::NotWindow,
        "one-time machine-ID cache warm with no UI wake",
    ),
    (
        "crates/horizon-core/src/machine_forward.rs",
        1,
        SpawnClass::NotWindow,
        "SSH port-forward supervisor thread",
    ),
    (
        "crates/horizon-core/src/machine_forward/worker.rs",
        1,
        SpawnClass::NotWindow,
        "SSH port-forward stderr reader",
    ),
    (
        "crates/horizon-core/src/machine_watch/reader.rs",
        1,
        SpawnClass::NotWindow,
        "remote machine watch stderr reader",
    ),
    (
        "crates/horizon-core/src/machine_watch/supervisor.rs",
        1,
        SpawnClass::NotWindow,
        "remote machine watch SSH reader thread",
    ),
    (
        "crates/horizon-core/src/notify/sink.rs",
        2,
        SpawnClass::NotWindow,
        "desktop notification subprocess runner and stream drainer",
    ),
    (
        "crates/horizon-core/src/process.rs",
        1,
        SpawnClass::NotWindow,
        "one-time process start-time cache warm with no UI wake",
    ),
    (
        "crates/horizon-core/src/sync.rs",
        2,
        SpawnClass::NotWindow,
        "Device Sync publisher daemon and bounded stop helper",
    ),
    (
        "crates/horizon-core/src/sync/home/network_proxy.rs",
        3,
        SpawnClass::NotWindow,
        "Device Sync home network proxy listener and relay threads",
    ),
    (
        "crates/horizon-core/src/sync/home/tailnet/process.rs",
        1,
        SpawnClass::NotWindow,
        "tailscale CLI output stream reader",
    ),
    (
        "crates/horizon-core/src/sync/subscriber.rs",
        2,
        SpawnClass::NotWindow,
        "Device Sync subscriber daemon and bounded stop helper",
    ),
];

const G3_EXCEPTIONS: &[(&str, &str)] = &[];

struct GuardConfig<'a> {
    g1_allowlist: &'a [(&'a str, usize, &'a str)],
    g2_classified: &'a [(&'a str, usize, SpawnClass, &'a str)],
    g3_exceptions: &'a [(&'a str, &'a str)],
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
        || G1_EXTRA_FILES.contains(&rel)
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

/// Strips line comments, block comments, string literals, raw strings, and char
/// literals from a single line while preserving brace and identifier tokens.
fn strip_non_code(line: &str, in_block_comment: &mut bool) -> String {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        if *in_block_comment {
            if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                *in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            break;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            *in_block_comment = true;
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(len);
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            out.push_str("\"\"");
            continue;
        }
        if bytes[i] == b'r' && i + 1 < len && (bytes[i + 1] == b'#' || bytes[i + 1] == b'"') {
            let mut j = i + 1;
            let mut hashes = 0usize;
            while j < len && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < len && bytes[j] == b'"' {
                let mut end_tok = String::with_capacity(hashes + 1);
                end_tok.push('"');
                for _ in 0..hashes {
                    end_tok.push('#');
                }
                if let Some(pos) = line[j + 1..].find(&end_tok) {
                    i = j + 1 + pos + end_tok.len();
                    out.push_str("\"\"");
                    continue;
                }
            }
        }
        if bytes[i] == b'\'' && i + 1 < len {
            if bytes[i + 1] == b'\\' {
                if let Some(rel_end) = line[i + 2..].find('\'')
                    && rel_end <= 6
                {
                    i = i + 2 + rel_end + 1;
                    out.push_str("''");
                    continue;
                }
            } else if i + 2 < len && bytes[i + 2] == b'\'' {
                i += 3;
                out.push_str("''");
                continue;
            }
        }
        if let Some(ch) = line[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn is_cfg_test_attribute(trimmed: &str) -> bool {
    if trimmed == "#[cfg(test)]" {
        return true;
    }
    if let Some(inner) = trimmed.strip_prefix("#[cfg(all(").and_then(|s| s.strip_suffix("))]")) {
        return inner.split(',').any(|part| part.trim() == "test");
    }
    false
}

/// Returns `(1-based line number, stripped code)` for non-test production lines.
fn production_code_lines(source: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::with_capacity(lines.len());
    let mut i = 0;
    let mut in_block_comment = false;

    while i < lines.len() {
        let trimmed = lines[i].trim();
        if !in_block_comment && is_cfg_test_attribute(trimmed) {
            i += 1;
            while i < lines.len() {
                let s = lines[i].trim();
                if s.is_empty() || s.starts_with("//") || s.starts_with("#[") {
                    i += 1;
                } else {
                    break;
                }
            }
            let mut brace_depth = 0i32;
            let mut saw_brace = false;
            while i < lines.len() {
                let code = strip_non_code(lines[i], &mut in_block_comment);
                for ch in code.chars() {
                    match ch {
                        '{' => {
                            brace_depth += 1;
                            saw_brace = true;
                        }
                        '}' => brace_depth -= 1,
                        _ => {}
                    }
                }
                i += 1;
                if (saw_brace && brace_depth <= 0) || (!saw_brace && code.contains(';')) {
                    break;
                }
            }
            continue;
        }
        let code = strip_non_code(lines[i], &mut in_block_comment);
        out.push((i + 1, code));
        i += 1;
    }
    out
}

fn is_ident_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn line_has_raw_thread_spawn(code: &str) -> bool {
    for needle in ["thread::spawn", "thread::Builder", "thread::scope"] {
        let mut start = 0;
        while let Some(pos) = code[start..].find(needle) {
            let abs = start + pos;
            let before_ok = abs == 0 || !is_ident_char(code.as_bytes()[abs - 1]);
            let after = abs + needle.len();
            let after_ok = after == code.len() || !is_ident_char(code.as_bytes()[after]);
            if before_ok && after_ok {
                return true;
            }
            start = abs + 1;
        }
    }
    if code.contains("use ") && code.contains("thread::") {
        let trimmed = code.trim();
        if trimmed.starts_with("use ")
            && (trimmed.contains("spawn") || trimmed.contains("Builder") || trimmed.contains("scope"))
        {
            return true;
        }
    }
    false
}

fn find_spawn_lines(prod_lines: &[(usize, String)]) -> Vec<usize> {
    prod_lines
        .iter()
        .filter(|(_, code)| line_has_raw_thread_spawn(code))
        .map(|(line_no, _)| *line_no)
        .collect()
}

fn contains_ticket_start(code: &str) -> bool {
    code.contains(".begin(WorkSource::")
        || code.contains(".spawn(WorkSource::")
        || code.contains(".spawn_joinable(WorkSource::")
        || code.contains(".spawn_service(WorkSource::")
}

fn contains_private_time_check(code: &str) -> bool {
    code.contains(".elapsed()") || code.contains(".duration_since(") || code.contains(".saturating_duration_since(")
}

fn contains_periodic_gate_check(code: &str) -> bool {
    code.contains(".due(") || code.contains(".due_since(") || code.contains(".is_due(")
}

fn extract_fn_name(code: &str) -> Option<String> {
    let idx = code.find("fn ")?;
    if idx > 0 && is_ident_char(code.as_bytes()[idx - 1]) {
        return None;
    }
    let rest = &code[idx + 3..];
    let name: String = rest
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// Scans functions in a G1 file for clause G3: any function containing a
/// ticketed start (`WorkSource::`) and a raw elapsed/duration check without
/// `PeriodicGate::due`.
fn check_g3_in_file(rel: &str, prod_lines: &[(usize, String)], exceptions: &[(&str, &str)], errors: &mut Vec<String>) {
    let mut i = 0;
    while i < prod_lines.len() {
        let (fn_line, ref header_code) = prod_lines[i];
        let Some(fn_name) = extract_fn_name(header_code) else {
            i += 1;
            continue;
        };
        let mut brace_depth = 0i32;
        let mut saw_brace = false;
        let mut has_start: Option<usize> = None;
        let mut has_time_check = false;
        let mut has_gate = false;
        let mut j = i;

        while j < prod_lines.len() {
            let (ln, ref code) = prod_lines[j];
            if contains_ticket_start(code) && has_start.is_none() {
                has_start = Some(ln);
            }
            if contains_private_time_check(code) {
                has_time_check = true;
            }
            if contains_periodic_gate_check(code) {
                has_gate = true;
            }
            for ch in code.chars() {
                match ch {
                    '{' => {
                        brace_depth += 1;
                        saw_brace = true;
                    }
                    '}' => brace_depth -= 1,
                    _ => {}
                }
            }
            j += 1;
            if (saw_brace && brace_depth <= 0) || (!saw_brace && code.contains(';')) {
                break;
            }
        }

        if let Some(start_line) = has_start
            && has_time_check
            && !has_gate
            && !exceptions.iter().any(|(f, name)| *f == rel && *name == fn_name)
        {
            errors.push(format!(
                "time-gated start without PeriodicGate in {rel}:{start_line} (fn {fn_name} at line {fn_line})"
            ));
        }

        i = j.max(i + 1);
    }
}

fn check_workspace_sources(root: &Path, config: &GuardConfig<'_>) -> Result<(), Vec<String>> {
    let mut files = Vec::new();
    for dir in ["crates/horizon-ui/src", "crates/horizon-core/src"] {
        collect_rs_files(&root.join(dir), root, &mut files);
    }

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

    let mut errors = Vec::new();
    let mut seen_g1: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut seen_g2: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut registry_spawns: Option<Vec<usize>> = None;

    for (rel, path) in &files {
        let source = fs::read_to_string(path).unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
        let prod = production_code_lines(&source);
        let spawns = find_spawn_lines(&prod);

        if rel == REGISTRY_FILE {
            registry_spawns = Some(spawns);
            continue;
        }

        if is_g1_path(rel) {
            check_g3_in_file(rel, &prod, config.g3_exceptions, &mut errors);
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

    // Validate G1: every spawn must match G1_ALLOWLIST exactly; stale entries fail.
    for (rel, lines) in &seen_g1 {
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
                "stale G1_ALLOWLIST entry {file} (expected {expected}, found 0): remove it from background_work_guard.rs"
            ));
        }
    }

    // Validate G2: every core/non-G1 UI spawn must match G2_CLASSIFIED exactly; stale entries fail.
    for (rel, lines) in &seen_g2 {
        match g2_table.get(rel.as_str()) {
            Some(&(expected, _class)) if expected == lines.len() => {}
            Some(&(expected, class)) => errors.push(format!(
                "new thread in {rel}:{}: expected {expected} ({class:?}), found {}: \
                 start it with BackgroundWork::spawn, or classify it in background_work_guard.rs",
                lines[0],
                lines.len()
            )),
            None => errors.push(format!(
                "new thread in {rel}:{}: start it with BackgroundWork::spawn, or classify it in background_work_guard.rs",
                lines[0]
            )),
        }
    }
    for (file, expected, class, _) in config.g2_classified {
        if !seen_g2.contains_key(*file) {
            errors.push(format!(
                "stale G2_CLASSIFIED entry {file} (expected {expected}, {class:?}, found 0): remove it from background_work_guard.rs"
            ));
        }
    }

    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

#[test]
fn workspace_obeys_background_work_spawn_and_gate_guard() {
    let root = workspace_root();
    let config = GuardConfig {
        g1_allowlist: G1_ALLOWLIST,
        g2_classified: G2_CLASSIFIED,
        g3_exceptions: G3_EXCEPTIONS,
        check_registry: true,
    };
    if let Err(errors) = check_workspace_sources(&root, &config) {
        panic!("background_work_guard failed:\n{}", errors.join("\n"));
    }
}

#[test]
fn guard_rejects_bare_spawn_in_g1_fixture() {
    let temp = tempfile::tempdir().expect("tempdir");
    let rogue = temp.path().join("crates/horizon-ui/src/app/rogue_worker.rs");
    fs::create_dir_all(rogue.parent().expect("parent")).expect("mkdir");
    fs::write(
        &rogue,
        "pub fn launch() {\n    let _ = std::thread::spawn(move || {});\n}\n",
    )
    .expect("write fixture");

    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_exceptions: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config)
        .expect_err("bare std::thread::spawn in scanned G1 path must fail the guard");
    let joined = err.join("\n");
    assert!(
        joined.contains("crates/horizon-ui/src/app/rogue_worker.rs:2"),
        "expected file and line 2 in guard error, got:\n{joined}"
    );
}

#[test]
fn guard_rejects_stale_allowlist_entry_when_spawn_is_removed() {
    let temp = tempfile::tempdir().expect("tempdir");
    let clean = temp.path().join("crates/horizon-ui/src/app/migrated.rs");
    fs::create_dir_all(clean.parent().expect("parent")).expect("mkdir");
    fs::write(&clean, "pub fn launch() {}\n").expect("write fixture");

    let config = GuardConfig {
        g1_allowlist: &[("crates/horizon-ui/src/app/migrated.rs", 1, "already migrated")],
        g2_classified: &[],
        g3_exceptions: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config).expect_err("stale G1_ALLOWLIST entry must fail the guard");
    let joined = err.join("\n");
    assert!(
        joined.contains("stale G1_ALLOWLIST entry crates/horizon-ui/src/app/migrated.rs"),
        "expected stale allowlist message, got:\n{joined}"
    );
}

#[test]
fn guard_rejects_unclassified_core_spawn_in_g2_fixture() {
    let temp = tempfile::tempdir().expect("tempdir");
    let rogue = temp.path().join("crates/horizon-core/src/rogue_core.rs");
    fs::create_dir_all(rogue.parent().expect("parent")).expect("mkdir");
    fs::write(
        &rogue,
        "pub fn start() {\n    let _ = std::thread::Builder::new().spawn(|| {});\n}\n",
    )
    .expect("write fixture");

    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_exceptions: &[],
        check_registry: false,
    };
    let err = check_workspace_sources(temp.path(), &config).expect_err("unclassified horizon-core spawn must fail G2");
    let joined = err.join("\n");
    assert!(
        joined.contains("new thread in crates/horizon-core/src/rogue_core.rs:2")
            && joined.contains("classify it in background_work_guard.rs"),
        "expected G2 classification failure, got:\n{joined}"
    );
}

#[test]
fn guard_rejects_time_gated_start_without_periodic_gate_in_g3_fixture() {
    let temp = tempfile::tempdir().expect("tempdir");
    let private_timer = temp.path().join("crates/horizon-ui/src/app/private_timer.rs");
    fs::create_dir_all(private_timer.parent().expect("parent")).expect("mkdir");
    fs::write(
        &private_timer,
        "fn poll_later(&mut self) {\n    if self.last.elapsed() >= every {\n        let _t = self.background.begin(WorkSource::SettingsIo);\n    }\n}\n",
    )
    .expect("write fixture");

    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_exceptions: &[],
        check_registry: false,
    };
    let err =
        check_workspace_sources(temp.path(), &config).expect_err("time-gated start without PeriodicGate must fail G3");
    let joined = err.join("\n");
    assert!(
        joined.contains("time-gated start without PeriodicGate")
            && joined.contains("crates/horizon-ui/src/app/private_timer.rs:3"),
        "expected G3 periodic-gate error with file and line 3, got:\n{joined}"
    );
}

#[test]
fn guard_accepts_time_gated_start_using_periodic_gate() {
    let temp = tempfile::tempdir().expect("tempdir");
    let gated = temp.path().join("crates/horizon-ui/src/app/gated_timer.rs");
    fs::create_dir_all(gated.parent().expect("parent")).expect("mkdir");
    fs::write(
        &gated,
        "fn poll_later(&mut self, now: Instant) {\n    if !self.gate.due(&self.background, now, every) {\n        return;\n    }\n    let _t = self.background.begin(WorkSource::SettingsIo);\n}\n",
    )
    .expect("write fixture");

    let config = GuardConfig {
        g1_allowlist: &[],
        g2_classified: &[],
        g3_exceptions: &[],
        check_registry: false,
    };
    check_workspace_sources(temp.path(), &config).expect("PeriodicGate usage must pass G3");
}
