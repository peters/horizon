//! End-to-end scripted-peer tests for remote host file selection and staging.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use browserctl_core::{BrowserCommand, BrowserInput, BrowserModifiers, FileChooserAnswer, FileChooserRequest};
use serde_json::{Value, json};

use super::RemoteHostSlot;
use super::file_chooser::HostStager;
use super::view::{HostChannel, HostOpener, HostPage, HostView};
use crate::browser::{BackendKind, BrowserPanelState, BrowserStatus};

const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";
const PAGE: &str = "profile-mail-0123456789ab";
const DEADLINE: Duration = Duration::from_secs(10);

#[derive(Clone)]
struct ChooserScript {
    query_nodes: Value,
    refuse_act: Option<&'static str>,
    seen: Arc<Mutex<Vec<(String, Value)>>>,
}

impl ChooserScript {
    fn new(query_nodes: Value) -> Self {
        Self {
            query_nodes,
            refuse_act: None,
            seen: Arc::default(),
        }
    }

    fn calls_of(&self, tool: &str) -> Vec<Value> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(name, _)| name == tool)
            .map(|(_, args)| args.clone())
            .collect()
    }

    fn wait_for(&self, tool: &str) {
        let deadline = Instant::now() + DEADLINE;
        while Instant::now() < deadline {
            if !self.calls_of(tool).is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the peer was never asked {tool}");
    }
}

fn answer(peer: UnixStream, script: &ChooserScript) {
    let mut input = peer.try_clone().expect("socket input");
    let mut output = BufReader::new(peer);
    loop {
        let mut line = String::new();
        match output.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = request.get("id").cloned();
        let method = request.get("method").and_then(Value::as_str).unwrap_or_default();
        if method == "notifications/initialized" {
            continue;
        }
        let result = if id.is_none() {
            None
        } else if method == "initialize" {
            Some(json!({ "protocolVersion": "2025-11-25", "capabilities": { "tools": {} } }))
        } else {
            let name = request["params"]["name"].as_str().unwrap_or_default().to_string();
            let arguments = request["params"]["arguments"].clone();
            script
                .seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((name.clone(), arguments));
            if name == "browser_act"
                && let Some(reason) = script.refuse_act
            {
                Some(json!({
                    "content": [{ "type": "text", "text": reason }],
                    "isError": true,
                }))
            } else {
                Some(match name.as_str() {
                    "browser_create" => json!({
                        "content": [{ "type": "text", "text": "created" }],
                        "structuredContent": {
                            "panel": {
                                "panel_id": PAGE,
                                "url": "https://example.test/upload",
                                "title": "Upload",
                                "backend": "chromium",
                            },
                        },
                        "isError": false,
                    }),
                    "browser_screenshot" => json!({
                        "content": [
                            { "type": "image", "data": PIXEL, "mimeType": "image/png" },
                        ],
                        "structuredContent": { "panel_id": PAGE, "width": 1, "height": 1 },
                        "isError": false,
                    }),
                    "browser_query" => json!({
                        "content": [{ "type": "text", "text": "query" }],
                        "structuredContent": {
                            "panel_id": PAGE,
                            "nodes": script.query_nodes,
                        },
                        "isError": false,
                    }),
                    _ => json!({
                        "content": [{ "type": "text", "text": "ok" }],
                        "structuredContent": { "panel_id": PAGE },
                        "isError": false,
                    }),
                })
            }
        };
        if let (Some(id), Some(result)) = (id, result) {
            let answer = json!({ "jsonrpc": "2.0", "id": id, "result": result });
            if writeln!(input, "{answer}").is_err() || input.flush().is_err() {
                return;
            }
        }
    }
}

#[derive(Clone)]
struct FakeStager {
    root: PathBuf,
    created: Arc<Mutex<Vec<String>>>,
    staged: Arc<Mutex<Vec<(PathBuf, String)>>>,
    removed: Arc<Mutex<Vec<String>>>,
    fail_stage: Option<String>,
}

impl FakeStager {
    fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            created: Arc::default(),
            staged: Arc::default(),
            removed: Arc::default(),
            fail_stage: None,
        }
    }

    fn created(&self) -> Vec<String> {
        self.created
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn staged(&self) -> Vec<(PathBuf, String)> {
        self.staged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn removed(&self) -> Vec<String> {
        self.removed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl HostStager for FakeStager {
    fn create_directory(&self, _parent: &str, directory: &str) -> Result<(), String> {
        self.created
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(directory.to_string());
        Ok(())
    }

    fn stage_file(&self, file: &Path, directory: &str, subdirectory: usize, name: &str) -> Result<(), String> {
        if let Some(reason) = &self.fail_stage {
            return Err(reason.clone());
        }
        self.staged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((file.to_path_buf(), format!("{directory}/{subdirectory}/{name}")));
        Ok(())
    }

    fn remove_directory(&self, directory: &str) {
        self.removed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(directory.to_string());
    }

    fn remote_root(&self) -> &Path {
        &self.root
    }
}

struct StagedSocketChannel {
    stream: Option<UnixStream>,
    stager: Option<Box<dyn HostStager>>,
}

impl HostChannel for StagedSocketChannel {
    fn take_streams(&mut self) -> Option<(Box<dyn Write + Send>, Box<dyn BufRead + Send>)> {
        let stream = self.stream.take()?;
        let output = stream.try_clone().ok()?;
        Some((Box::new(stream), Box::new(BufReader::new(output))))
    }

    fn take_stager(&mut self) -> Option<Box<dyn HostStager>> {
        self.stager.take()
    }

    fn stop(&mut self) {
        self.stream = None;
    }
}

fn panel_with_stager(script: &ChooserScript, stager: FakeStager) -> BrowserPanelState {
    let (client, peer) = UnixStream::pair().expect("socket pair");
    let responder = script.clone();
    std::thread::spawn(move || answer(peer, &responder));
    let mut state = BrowserPanelState::inert();
    state.panel_local_id = "panel-mail".to_string();
    state.status = BrowserStatus::Starting;
    state.loading = true;
    let channel: Box<dyn HostChannel> = Box::new(StagedSocketChannel {
        stream: Some(client),
        stager: Some(Box::new(stager)),
    });
    let opener: HostOpener = Box::new(move || Ok(channel));
    let view = HostView::start(
        opener,
        HostPage {
            url: Some("https://example.test/upload".to_string()),
            profile: Some("mail".to_string()),
        },
        BackendKind::ChromiumCdp,
        Arc::clone(&state.frame_slot),
    );
    state.remote_host = Some(RemoteHostSlot {
        view: Some(view),
        target: "127.0.0.1".to_string(),
        profile: Some("mail".to_string()),
        failure: None,
    });
    state
}

fn settled(panel: &mut BrowserPanelState) {
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        panel.drain_events();
        if panel.status == BrowserStatus::Ready && panel.frame_slot.latest().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the panel never settled: {:?}", panel.status);
}

fn file_input_nodes() -> Value {
    json!([{
        "ref": "node-file-1",
        "enabled": true,
        "visible": true,
        "bounds": { "x": 10.0, "y": 20.0, "width": 120.0, "height": 32.0 },
        "file_input": {
            "accept": ".pdf",
            "accept_truncated": false,
            "multiple": false,
            "files": 0
        }
    }])
}

fn wait_for_chooser_open(panel: &mut BrowserPanelState) -> FileChooserRequest {
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        panel.drain_events();
        if let Some(request) = panel.frame_slot.file_chooser().request() {
            return (*request).clone();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the remote host file chooser never opened");
}

fn wait_for_chooser_closed(panel: &mut BrowserPanelState) {
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        panel.drain_events();
        if panel.frame_slot.file_chooser().request().is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the remote host file chooser never closed");
}

#[test]
fn toolbar_file_chooser_stages_chosen_file_calls_set_files_and_cleans_up() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pdf = dir.path().join("report 2026.pdf");
    std::fs::write(&pdf, b"synthetic pdf").expect("write pdf");

    let script = ChooserScript::new(file_input_nodes());
    let stager = FakeStager::new("/srv/state");
    let mut panel = panel_with_stager(&script, stager.clone());
    settled(&mut panel);
    assert!(panel.frame_slot.file_chooser().supported());

    assert!(panel.request_remote_host_file_chooser());
    let request = wait_for_chooser_open(&mut panel);
    assert!(request.relayed);
    assert!(!request.multiple);
    assert_eq!(request.accept, ".pdf");
    assert_eq!(request.origin, "https://example.test");

    assert!(
        panel
            .frame_slot
            .file_chooser()
            .respond(request.id, FileChooserAnswer::Files(vec![pdf.clone()]))
    );
    wait_for_chooser_closed(&mut panel);

    let created = stager.created();
    let uploaded = stager.staged();
    let removed = stager.removed();
    assert_eq!(created.len(), 1);
    assert!(created[0].starts_with("/srv/state/browser-staging/panel-"));
    assert_eq!(uploaded.len(), 1);
    assert_eq!(uploaded[0].0, pdf);
    assert!(uploaded[0].1.ends_with("/0/report_2026.pdf"));
    assert_eq!(
        removed, created,
        "the remote staging directory is removed after set_files"
    );

    let set_files = script
        .calls_of("browser_act")
        .into_iter()
        .find(|call| call["action"] == json!("set_files"))
        .expect("set_files call");
    assert_eq!(set_files["panel_id"], json!(PAGE));
    assert_eq!(set_files["ref"], json!("node-file-1"));
    assert_eq!(set_files["files"], json!([uploaded[0].1]));
    panel.stop();
}

#[test]
fn clicking_a_visible_file_input_opens_the_chooser_instead_of_clicking() {
    let script = ChooserScript::new(file_input_nodes());
    let stager = FakeStager::new("/srv/state");
    let mut panel = panel_with_stager(&script, stager);
    settled(&mut panel);
    script.wait_for("browser_query");

    assert!(panel.try_send(BrowserCommand::Input(BrowserInput::MouseRelease {
        x: 50.0,
        y: 35.0,
        button: browserctl_core::BrowserButton::Left,
        click_count: 1,
        buttons: 0,
        modifiers: BrowserModifiers::none(),
    })));
    let request = wait_for_chooser_open(&mut panel);
    assert!(request.relayed);
    assert!(
        script
            .calls_of("browser_act")
            .iter()
            .all(|call| call["action"] != json!("click")),
        "clicking a visible file input opens the chooser instead of sending a dead click"
    );
    panel.stop();
}

#[test]
fn cancelling_the_file_chooser_stages_nothing_and_closes_the_request() {
    let script = ChooserScript::new(file_input_nodes());
    let stager = FakeStager::new("/srv/state");
    let mut panel = panel_with_stager(&script, stager.clone());
    settled(&mut panel);

    assert!(panel.request_remote_host_file_chooser());
    let request = wait_for_chooser_open(&mut panel);
    assert!(
        panel
            .frame_slot
            .file_chooser()
            .respond(request.id, FileChooserAnswer::Cancel)
    );
    wait_for_chooser_closed(&mut panel);
    assert!(stager.created().is_empty());
    assert!(stager.staged().is_empty());
    assert!(script.calls_of("browser_act").is_empty());
    panel.stop();
}

#[test]
fn host_refusal_and_staging_failure_clean_up_and_keep_chooser_open_for_retry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pdf = dir.path().join("report.pdf");
    std::fs::write(&pdf, b"synthetic pdf").expect("write pdf");

    let mut script = ChooserScript::new(file_input_nodes());
    script.refuse_act = Some("stale file input ref");
    let stager = FakeStager::new("/srv/state");
    let mut panel = panel_with_stager(&script, stager.clone());
    settled(&mut panel);

    assert!(panel.request_remote_host_file_chooser());
    let request = wait_for_chooser_open(&mut panel);
    assert!(
        panel
            .frame_slot
            .file_chooser()
            .respond(request.id, FileChooserAnswer::Files(vec![pdf.clone()]))
    );

    let deadline = Instant::now() + DEADLINE;
    let error = loop {
        panel.drain_events();
        if let Some(error) = panel.frame_slot.file_chooser().take_error() {
            break error;
        }
        assert!(Instant::now() < deadline, "the refusal error never reached the chooser");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(error, "stale file input ref");
    assert!(panel.frame_slot.file_chooser().request().is_some());
    assert_eq!(stager.removed(), stager.created());
    panel.stop();

    let script = ChooserScript::new(file_input_nodes());
    let mut failing_stager = FakeStager::new("/srv/state");
    failing_stager.fail_stage = Some("disk full".to_string());
    let mut panel = panel_with_stager(&script, failing_stager.clone());
    settled(&mut panel);

    assert!(panel.request_remote_host_file_chooser());
    let request = wait_for_chooser_open(&mut panel);
    assert!(
        panel
            .frame_slot
            .file_chooser()
            .respond(request.id, FileChooserAnswer::Files(vec![pdf]))
    );
    let deadline = Instant::now() + DEADLINE;
    let error = loop {
        panel.drain_events();
        if let Some(error) = panel.frame_slot.file_chooser().take_error() {
            break error;
        }
        assert!(Instant::now() < deadline, "the staging error never reached the chooser");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(error, "disk full");
    assert_eq!(failing_stager.removed(), failing_stager.created());
    panel.stop();
}

#[test]
fn navigation_closes_an_open_chooser_and_pages_without_file_inputs_report_a_note() {
    let script = ChooserScript::new(file_input_nodes());
    let stager = FakeStager::new("/srv/state");
    let mut panel = panel_with_stager(&script, stager);
    settled(&mut panel);

    assert!(panel.request_remote_host_file_chooser());
    let _request = wait_for_chooser_open(&mut panel);
    assert!(panel.try_send(BrowserCommand::Navigate("https://example.test/other".to_string())));
    wait_for_chooser_closed(&mut panel);
    panel.stop();

    let empty_script = ChooserScript::new(json!([]));
    let empty_stager = FakeStager::new("/srv/state");
    let mut empty_panel = panel_with_stager(&empty_script, empty_stager);
    settled(&mut empty_panel);
    assert!(empty_panel.request_remote_host_file_chooser());
    let deadline = Instant::now() + DEADLINE;
    while empty_panel.navigation_error.is_none() && Instant::now() < deadline {
        empty_panel.drain_events();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        empty_panel.navigation_error.as_deref(),
        Some("This page has no file upload input.")
    );
    assert!(empty_panel.frame_slot.file_chooser().request().is_none());
    empty_panel.stop();
}
