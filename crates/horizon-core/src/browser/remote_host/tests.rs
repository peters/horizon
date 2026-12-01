//! The panel side of a browser host against a scripted MCP peer. The peer speaks
//! the contract of a profile host: it answers the handshake, creates one page,
//! inlines one frame per screenshot, records every call and can refuse a call or
//! close the channel. No SSH server and no browser is needed for these tests, so
//! they prove the channel of a panel, not the machine that a person attaches.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use browserctl_core::{BrowserCommand, BrowserInput, BrowserKey, BrowserModifiers};
use browserctl_protocol::{MAX_VIEWPORT_AXIS, MIN_VIEWPORT_AXIS, clamp_viewport};
use serde_json::{Value, json};

use super::view::{HostChannel, HostOpener, HostPage, HostView};
use super::{HOST_INPUT_NOTE, PANEL_ACTOR, RemoteHostFailure, RemoteHostRefusal, RemoteHostSlot};
use crate::browser::{BackendKind, BrowserConfig, BrowserPanelState, BrowserStatus};

/// A 1x1 PNG, as a screenshot result inlines it.
const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";
const PAGE: &str = "profile-mail-0123456789ab";
const DEADLINE: Duration = Duration::from_secs(10);

/// What the scripted peer does, and what it was asked.
#[derive(Clone)]
struct Script {
    /// Calls the peer answers before it closes the channel.
    hang_up_after: Option<usize>,
    /// The one tool that the peer refuses, with its reason.
    refuse: Option<(&'static str, &'static str)>,
    /// Screenshots that the peer refuses before it paints, as a profile host
    /// refuses them before the first frame of a page.
    refuse_first_frames: Arc<Mutex<usize>>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Script {
    fn new() -> Self {
        Self {
            hang_up_after: None,
            refuse: None,
            refuse_first_frames: Arc::default(),
            seen: Arc::default(),
        }
    }

    /// A peer that answers `screenshot_unavailable` for its first frames, as a
    /// profile host does until the page paints.
    fn before_first_paint(frames: usize) -> Self {
        Self {
            refuse_first_frames: Arc::new(Mutex::new(frames)),
            ..Self::new()
        }
    }

    /// The tools that the peer answered, in order.
    fn tools(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter_map(|call| call.split_whitespace().next().map(str::to_string))
            .collect()
    }

    /// The arguments of the first call of `tool` that the peer answered.
    fn arguments(&self, tool: &str) -> Option<Value> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|call| call.starts_with(&format!("{tool} ")))
            .and_then(|call| serde_json::from_str(call.split_once(' ').map_or("", |(_, rest)| rest)).ok())
    }

    fn wait_for(&self, tool: &str) {
        self.wait_until(tool, |calls| {
            calls.iter().any(|call| call.starts_with(&format!("{tool} ")))
        });
    }

    /// The arguments of every answered call of `tool`.
    fn calls_of(&self, tool: &str) -> Vec<Value> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|call| call.starts_with(&format!("{tool} ")))
            .filter_map(|call| serde_json::from_str(call.split_once(' ').map_or("", |(_, rest)| rest)).ok())
            .collect()
    }

    /// The reason this peer refuses `tool`, when it refuses it now. A screenshot
    /// is refused until the scripted first paint, and one named tool is refused
    /// for the whole run.
    fn refusal(&self, tool: &str) -> Option<String> {
        if tool == "browser_screenshot" {
            let mut left = self
                .refuse_first_frames
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *left > 0 {
                *left -= 1;
                return Some("screenshot_unavailable: Browser has not received a frame".to_string());
            }
        }
        match self.refuse {
            Some((refused, reason)) if refused == tool => Some(reason.to_string()),
            _ => None,
        }
    }

    /// Wait until one answered call satisfies `wanted`, then give every answered
    /// call of `tool`. The pump carries a queued command on its next tick, so a
    /// test waits for the call instead of assuming one tick.
    fn wait_until(&self, tool: &str, wanted: impl Fn(&[String]) -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while Instant::now() < deadline {
            let calls = self
                .seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if wanted(&calls) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the peer was never asked {tool}: {:?}", self.tools());
    }
}

/// One end of a socket, as the transport of a panel.
struct SocketChannel(Option<UnixStream>);

impl HostChannel for SocketChannel {
    fn take_streams(&mut self) -> Option<(Box<dyn Write + Send>, Box<dyn BufRead + Send>)> {
        let stream = self.0.take()?;
        let output = stream.try_clone().ok()?;
        Some((Box::new(stream), Box::new(BufReader::new(output))))
    }

    fn stop(&mut self) {
        self.0 = None;
    }
}

/// A panel whose page belongs to a scripted host.
fn panel(script: &Script) -> BrowserPanelState {
    let (client, peer) = UnixStream::pair().expect("socket pair");
    let responder = script.clone();
    std::thread::spawn(move || answer(peer, &responder));
    let mut state = BrowserPanelState::inert();
    state.panel_local_id = "panel-mail".to_string();
    state.status = BrowserStatus::Starting;
    state.loading = true;
    let view = HostView::start(
        peer_opener(Box::new(SocketChannel(Some(client)))),
        HostPage {
            url: Some("https://example.test/".to_string()),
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

/// An opener that hands the view a channel that already exists.
fn peer_opener(channel: Box<dyn HostChannel>) -> HostOpener {
    Box::new(move || Ok(channel))
}

/// A panel whose channel never opens, because its opener keeps the worker thread
/// for `delay` and then reports the reason.
fn panel_with_slow_opener(delay: Duration, failure: RemoteHostFailure) -> BrowserPanelState {
    let mut state = BrowserPanelState::inert();
    state.panel_local_id = "panel-mail".to_string();
    state.status = BrowserStatus::Starting;
    state.loading = true;
    let view = HostView::start(
        Box::new(move || {
            std::thread::sleep(delay);
            Err(failure)
        }),
        HostPage {
            url: None,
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

/// A panel that reports a browser host and holds no channel, so a test of the
/// panel itself needs no peer and no engine.
fn host_panel_without_channel() -> BrowserPanelState {
    let mut state = BrowserPanelState::inert();
    state.panel_local_id = "panel-mail".to_string();
    state.remote_host = Some(RemoteHostSlot {
        view: None,
        target: "127.0.0.1".to_string(),
        profile: None,
        failure: None,
    });
    state
}

/// The panel state after the pump has published it, once `ready` holds or the
/// status is an error. A ready panel holds one frame of its page: the create
/// answer and the first screenshot are two calls of one tick.
fn settled(panel: &mut BrowserPanelState) -> BrowserStatus {
    let deadline = Instant::now() + DEADLINE;
    loop {
        panel.drain_events();
        let status = panel.status.clone();
        let ready = status == BrowserStatus::Ready && panel.frame_slot.latest().is_some();
        if ready || matches!(status, BrowserStatus::Error { .. }) {
            return status;
        }
        assert!(Instant::now() < deadline, "the panel never settled: {status:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One page of the contract that the peer serves, with the loop of a profile
/// host: one answer per request, and a closed channel after the scripted bound.
fn answer(peer: UnixStream, script: &Script) {
    let mut input = peer.try_clone().expect("socket input");
    let mut output = BufReader::new(peer);
    let mut answered = 0usize;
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
                .push(format!("{name} {arguments}"));
            answered += 1;
            if let Some(reason) = script.refusal(&name) {
                Some(json!({
                    "content": [{ "type": "text", "text": reason }],
                    "isError": true,
                }))
            } else {
                Some(match name.as_str() {
                    // The shape of a real `browser_create`: the page arrives
                    // under `panel`, and the page id belongs to that object.
                    "browser_create" => json!({
                        "content": [{ "type": "text", "text": "created" }],
                        "structuredContent": {
                            "action_id": "create-1",
                            "navigation": "committed",
                            "panel": {
                                "panel_id": PAGE,
                                "url": "https://example.test/",
                                "title": "Example",
                                "backend": "chromium",
                            },
                            "startup_millis": 601,
                        },
                        "isError": false,
                    }),
                    "browser_screenshot" => json!({
                        "content": [
                            { "type": "text", "text": "{\"path\":\"/srv/state/captures/frame.png\"}" },
                            { "type": "image", "data": PIXEL, "mimeType": "image/png" },
                        ],
                        "structuredContent": { "panel_id": PAGE, "width": 1, "height": 1 },
                        "isError": false,
                    }),
                    "browser_panel" => json!({
                        "content": [{ "type": "text", "text": "panel" }],
                        "structuredContent": {
                            "panel_id": PAGE,
                            "url": "https://example.test/",
                            "title": "Example",
                            "backend": "chromium",
                        },
                        "isError": false,
                    }),
                    _ => json!({
                        "content": [{ "type": "text", "text": "accepted" }],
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
            if script.hang_up_after.is_some_and(|limit| answered >= limit) {
                return;
            }
        }
    }
}

#[test]
fn a_panel_creates_its_page_on_the_host_and_shows_the_first_frame() {
    let script = Script::new();
    let mut panel = panel(&script);
    assert_eq!(settled(&mut panel), BrowserStatus::Ready);
    assert_eq!(
        script.arguments("browser_create"),
        Some(json!({ "target": "mail", "url": "https://example.test/" })),
        "the page belongs to the profile of the host and opens at the requested URL"
    );
    assert!(panel.frame_slot.latest().is_some(), "the first frame is in the slot");
    let frame = panel.frame_slot.latest().expect("frame");
    assert_eq!((frame.width, frame.height), (1, 1), "the inline PNG is decoded");
    assert_eq!(panel.url.as_deref(), Some("https://example.test/"));
    assert_eq!(panel.title, "Example");
    assert_eq!(
        panel.backend(),
        BackendKind::ChromiumCdp,
        "the panel reports the engine that the host runs"
    );
    assert_eq!(panel.remote_host_target(), Some("127.0.0.1"));
    assert_eq!(panel.remote_host_profile(), Some("mail"));
}

#[test]
fn a_key_press_and_a_page_scroll_reach_the_page_of_the_host() {
    let script = Script::new();
    let mut panel = panel(&script);
    assert_eq!(settled(&mut panel), BrowserStatus::Ready);
    assert!(panel.try_send(BrowserCommand::Input(BrowserInput::KeyDown {
        physical_key: Some(BrowserKey::Tab),
        key: BrowserKey::Tab,
        text: None,
        modifiers: BrowserModifiers::none(),
        repeat: false,
        edit_command: None,
    })));
    assert!(panel.try_send(BrowserCommand::Input(BrowserInput::InsertText {
        text: "A".to_string()
    })));
    assert!(panel.try_send(BrowserCommand::Input(BrowserInput::Wheel {
        x: 10.0,
        y: 20.0,
        delta_x: 0.0,
        delta_y: -120.0,
        modifiers: BrowserModifiers::none(),
    })));
    // The pump carries the queue on its next tick, so wait for the last call of
    // the three instead of assuming that one tick held them all.
    script.wait_until("browser_act", |calls| {
        let arguments = calls
            .iter()
            .filter(|call| call.starts_with("browser_act "))
            .filter_map(|call| serde_json::from_str::<Value>(call.split_once(' ').map_or("", |(_, rest)| rest)).ok())
            .collect::<Vec<Value>>();
        arguments.iter().any(|call| call["action"] == json!("scroll"))
            && arguments.iter().any(|call| call["key"] == json!("Tab"))
            && arguments.iter().any(|call| call["key"] == json!("Shift+a"))
    });
    let presses = script.calls_of("browser_act");
    assert!(
        presses.contains(&json!({ "action": "press", "key": "Tab", "count": 1, "panel_id": PAGE })),
        "a key reaches the focused element of the page: {presses:?}"
    );
    assert!(
        presses.contains(&json!({ "action": "press", "key": "Shift+a", "count": 1, "panel_id": PAGE })),
        "committed text keeps its US-layout base key: {presses:?}"
    );
    assert!(
        presses.contains(&json!({ "action": "scroll", "delta_x": 0.0, "delta_y": -120.0, "panel_id": PAGE })),
        "a wheel scrolls the page, and the pointer position does not cross: {presses:?}"
    );
}

#[test]
fn a_navigation_reaches_the_page_of_the_host() {
    let script = Script::new();
    let mut panel = panel(&script);
    assert_eq!(settled(&mut panel), BrowserStatus::Ready);
    assert!(panel.try_send(BrowserCommand::Navigate("https://example.test/next".to_string())));
    script.wait_for("browser_navigate");
    assert_eq!(
        script.arguments("browser_navigate"),
        Some(json!({ "panel_id": PAGE, "url": "https://example.test/next" }))
    );
}

/// One left press and one left release of the pointer, as the panel sends them.
fn press_and_release(click_count: u32, button: browserctl_core::BrowserButton) -> [BrowserCommand; 2] {
    [
        BrowserCommand::Input(BrowserInput::MousePress {
            x: 30.5,
            y: 40.25,
            button,
            click_count,
            buttons: 1,
            modifiers: BrowserModifiers::none(),
        }),
        BrowserCommand::Input(BrowserInput::MouseRelease {
            x: 30.5,
            y: 40.25,
            button,
            click_count,
            buttons: 0,
            modifiers: BrowserModifiers::none(),
        }),
    ]
}

/// The calls of `browser_act` that clicked the page.
fn clicks(script: &Script) -> Vec<Value> {
    script
        .calls_of("browser_act")
        .into_iter()
        .filter(|call| call["action"] == json!("click"))
        .collect()
}

#[test]
fn a_release_reaches_the_host_as_one_click_at_its_point() {
    let script = Script::new();
    let mut panel = panel(&script);
    assert_eq!(settled(&mut panel), BrowserStatus::Ready);
    let [press, release] = press_and_release(1, browserctl_core::BrowserButton::Left);
    assert_eq!(
        panel.remote_host_refusal(&release),
        None,
        "a pointer position crosses as a click at its point"
    );
    assert!(panel.try_send(press), "the press is queued and becomes nothing");
    assert!(panel.try_send(release), "the click reaches the host");
    script.wait_for("browser_act");
    assert_eq!(
        clicks(&script),
        vec![json!({ "action": "click", "x": 30.5, "y": 40.25, "count": 1, "panel_id": PAGE })],
        "the release alone clicks the point, and the press adds no click"
    );
    assert_eq!(
        panel.remote_host_note(),
        Some(HOST_INPUT_NOTE),
        "the panel states what a click carries and what it does not"
    );
    assert!(
        HOST_INPUT_NOTE.contains("drag does not cross") && HOST_INPUT_NOTE.contains("modified click"),
        "the line states the pointer limits that stay: {HOST_INPUT_NOTE}"
    );
}

#[test]
fn a_double_click_reaches_the_host_as_two_single_clicks_and_never_as_three() {
    let script = Script::new();
    let mut panel = panel(&script);
    assert_eq!(settled(&mut panel), BrowserStatus::Ready);
    // The pointer of a double click sends a press and a release for each click,
    // and the second pair carries the click count two.
    for click_count in 1..=2 {
        for command in press_and_release(click_count, browserctl_core::BrowserButton::Left) {
            assert!(panel.try_send(command), "the pointer of a double click is queued");
        }
    }
    script.wait_until("browser_act", |calls| {
        calls.iter().filter(|call| call.contains("\"click\"")).count() >= 2
    });
    // The contract presses again for every click of its own count, so a count
    // from the release would add a third press here.
    assert_eq!(
        clicks(&script),
        vec![
            json!({ "action": "click", "x": 30.5, "y": 40.25, "count": 1, "panel_id": PAGE }),
            json!({ "action": "click", "x": 30.5, "y": 40.25, "count": 1, "panel_id": PAGE }),
        ],
        "two presses of the person are two clicks of the page"
    );
}

#[test]
fn a_panel_of_a_browser_host_carries_no_pointer_button_state() {
    let script = Script::new();
    let mut panel = panel(&script);
    assert_eq!(settled(&mut panel), BrowserStatus::Ready);
    assert!(
        !panel.carries_pointer_button_state(),
        "the channel carries no press, so a release that the person did not make is one click"
    );
    assert!(
        BrowserPanelState::inert().carries_pointer_button_state(),
        "a local engine holds a pressed button until its release"
    );
}

#[test]
fn a_release_of_another_mouse_button_is_refused_and_the_panel_names_the_left_click() {
    let script = Script::new();
    let mut panel = panel(&script);
    assert_eq!(settled(&mut panel), BrowserStatus::Ready);
    let [press, release] = press_and_release(1, browserctl_core::BrowserButton::Right);
    assert!(panel.try_send(press), "the press is queued and becomes nothing");
    assert!(
        panel.try_send(release),
        "the release is queued and the channel refuses it"
    );
    let deadline = Instant::now() + DEADLINE;
    loop {
        panel.drain_events();
        if panel.navigation_error.is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the panel never showed the reason of the refused button"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        panel.navigation_error.as_deref(),
        Some(RemoteHostRefusal::Button.message()),
        "the panel names the left click and the way forward"
    );
    assert_eq!(
        RemoteHostRefusal::Button.code(),
        "remote_host_button_unsupported",
        "the reason is typed"
    );
    assert!(
        clicks(&script).is_empty(),
        "a right click never reaches the page as a left click: {:?}",
        clicks(&script)
    );
}

#[test]
fn a_modified_left_release_is_refused_and_never_clicks_without_its_modifier() {
    assert_eq!(
        RemoteHostRefusal::ModifiedClick.code(),
        "remote_host_modified_click_unsupported",
        "the reason is typed"
    );
    for modifiers in [
        BrowserModifiers {
            ctrl: true,
            ..BrowserModifiers::none()
        },
        BrowserModifiers {
            alt: true,
            ..BrowserModifiers::none()
        },
        BrowserModifiers {
            meta: true,
            ..BrowserModifiers::none()
        },
        BrowserModifiers {
            shift: true,
            ..BrowserModifiers::none()
        },
    ] {
        let script = Script::new();
        let mut panel = panel(&script);
        assert_eq!(settled(&mut panel), BrowserStatus::Ready);
        let press = BrowserCommand::Input(BrowserInput::MousePress {
            x: 30.5,
            y: 40.25,
            button: browserctl_core::BrowserButton::Left,
            click_count: 1,
            buttons: 1,
            modifiers,
        });
        let release = BrowserCommand::Input(BrowserInput::MouseRelease {
            x: 30.5,
            y: 40.25,
            button: browserctl_core::BrowserButton::Left,
            click_count: 1,
            buttons: 0,
            modifiers,
        });
        assert!(panel.try_send(press), "the press is queued and becomes nothing");
        assert!(
            panel.try_send(release),
            "the release is queued and the channel refuses it: {modifiers:?}"
        );
        let deadline = Instant::now() + DEADLINE;
        loop {
            panel.drain_events();
            if panel.navigation_error.is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the panel never showed the reason of the modified click: {modifiers:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            panel.navigation_error.as_deref(),
            Some(RemoteHostRefusal::ModifiedClick.message()),
            "the panel names the unmodified left click and the device panel: {modifiers:?}"
        );
        assert!(
            clicks(&script).is_empty(),
            "a modified click never reaches the page as an unmodified left click: {modifiers:?} {:?}",
            clicks(&script)
        );
        panel.stop();
    }
}

#[test]
fn a_refusal_of_the_host_reaches_the_panel_with_the_reason_of_the_host() {
    let mut script = Script::new();
    script.refuse = Some((
        "browser_act",
        "browser action act-1 failed (unsupported_backend): the page takes no press",
    ));
    let mut panel = panel(&script);
    assert_eq!(settled(&mut panel), BrowserStatus::Ready);
    assert!(panel.try_send(BrowserCommand::Input(BrowserInput::KeyDown {
        physical_key: Some(BrowserKey::Enter),
        key: BrowserKey::Enter,
        text: None,
        modifiers: BrowserModifiers::none(),
        repeat: false,
        edit_command: None,
    })));
    let deadline = Instant::now() + DEADLINE;
    loop {
        panel.drain_events();
        if panel.navigation_error.is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the refusal of the host never reached the panel"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        panel.navigation_error.as_deref(),
        Some("browser action act-1 failed (unsupported_backend): the page takes no press"),
        "the panel shows the reason of the host, unchanged"
    );
    assert_eq!(
        panel.status,
        BrowserStatus::Ready,
        "a refused call of one command does not end the page"
    );
}

#[test]
fn a_closed_panel_closes_its_page_on_the_host() {
    let script = Script::new();
    let mut panel = panel(&script);
    assert_eq!(settled(&mut panel), BrowserStatus::Ready);
    panel.stop();
    script.wait_for("browser_close");
    assert!(
        panel.is_remote_host(),
        "a closed panel keeps the backend that it reports"
    );
    assert!(!panel.remote_host_is_live(), "a closed panel holds no channel");
    assert_eq!(
        script.arguments("browser_close"),
        Some(json!({ "panel_id": PAGE })),
        "the page of the host belongs to this panel, so it closes with it"
    );
}

#[test]
fn a_host_that_disappears_mid_session_ends_the_panel_with_a_typed_reason() {
    let mut script = Script::new();
    // The handshake, the create and one screenshot, then the channel closes.
    script.hang_up_after = Some(3);
    let mut panel = panel(&script);
    let deadline = Instant::now() + DEADLINE;
    let status = loop {
        panel.drain_events();
        if matches!(panel.status, BrowserStatus::Error { .. }) {
            break panel.status.clone();
        }
        assert!(Instant::now() < deadline, "the panel did not end: {:?}", panel.status);
        std::thread::sleep(Duration::from_millis(20));
    };
    let BrowserStatus::Error { message } = status else {
        unreachable!("the loop breaks on an error");
    };
    assert!(
        message.contains("channel to the browser host ended"),
        "the reason is the fixed text of the typed failure: {message}"
    );
    assert!(
        panel.is_remote_host(),
        "the panel keeps the backend that names its host, so a retry reaches that host again"
    );
    assert!(panel.can_retry(), "a stopped panel can open a new channel");
    assert!(
        panel.remote_host_target().is_some(),
        "the panel still reports the host that it uses"
    );
    assert!(
        panel
            .remote_status
            .as_deref()
            .is_some_and(|note| note.contains("127.0.0.1")),
        "the panel names the host that ended: {:?}",
        panel.remote_status
    );
}

#[test]
fn a_refusal_before_the_first_frame_does_not_stick_to_a_painting_panel() {
    let script = Script::before_first_paint(2);
    let mut panel = panel(&script);
    // `settled` waits for a frame, which is the third screenshot of this peer.
    assert_eq!(settled(&mut panel), BrowserStatus::Ready);
    panel.drain_events();
    assert!(
        panel.frame_slot.latest().is_some(),
        "the panel paints after the refused captures"
    );
    assert_eq!(
        panel.navigation_error, None,
        "the note of a frame that the host could not capture before the paint is gone"
    );
}

#[test]
fn a_channel_that_never_opens_does_not_hold_the_thread_that_asked() {
    /// How long the stand-in opener holds its worker thread.
    const OPEN_DELAY: Duration = Duration::from_millis(1500);
    let started = Instant::now();
    let mut panel = panel_with_slow_opener(OPEN_DELAY, RemoteHostFailure::NO_ANSWER);
    let asked = started.elapsed();
    assert!(
        asked < Duration::from_millis(200),
        "creating the panel never waits for the host: {asked:?}"
    );
    assert!(
        panel.remote_host_failure().is_none(),
        "the panel starts with no reason and keeps painting"
    );
    let deadline = Instant::now() + DEADLINE;
    while panel.remote_host_failure().is_none() && Instant::now() < deadline {
        panel.drain_events();
        std::thread::sleep(Duration::from_millis(20));
    }
    panel.drain_events();
    assert_eq!(
        panel.remote_host_failure().map(|failure| failure.code),
        Some("remote_host_no_answer"),
        "the reason of the worker thread reaches the panel as a typed state"
    );
    assert!(matches!(panel.status, BrowserStatus::Error { .. }));
    assert!(
        panel.remote_host_target().is_some(),
        "the panel still reports the host that it uses"
    );
}

#[test]
fn a_relaunch_of_a_panel_whose_host_does_not_answer_returns_at_once() {
    let mut state = BrowserPanelState::inert();
    state.panel_local_id = "panel-mail".to_string();
    // A backend with no view is what a failed channel leaves behind, which is the
    // state in which the person sees the Retry button.
    state.remote_host = Some(RemoteHostSlot {
        view: None,
        target: "127.0.0.1".to_string(),
        profile: Some("mail".to_string()),
        failure: Some(RemoteHostFailure::UNREACHABLE),
    });
    state.status = BrowserStatus::Error {
        message: RemoteHostFailure::UNREACHABLE.message.to_string(),
    };
    let started = Instant::now();
    state.relaunch();
    let asked = started.elapsed();
    assert!(
        asked < Duration::from_millis(200),
        "the retry of the person never waits for ssh: {asked:?}"
    );
    assert_eq!(
        state.status,
        BrowserStatus::Starting,
        "the panel shows that it is starting while the host is contacted"
    );
    let deadline = Instant::now() + DEADLINE;
    while state.remote_host_failure().is_none() && Instant::now() < deadline {
        state.drain_events();
        std::thread::sleep(Duration::from_millis(20));
    }
    state.drain_events();
    assert!(
        state
            .remote_host_failure()
            .is_some_and(|failure| failure.code == "remote_host_unreachable"
                || failure.code == "remote_host_no_answer"),
        "a host that does not answer ends the retry with a typed reason: {:?}",
        state.remote_host_failure()
    );
}

#[test]
fn a_local_panel_keeps_its_own_backend_and_capabilities() {
    let panel = BrowserPanelState::inert();
    assert!(!panel.is_remote_host());
    assert_eq!(panel.remote_host_target(), None);
    assert_eq!(panel.remote_host_profile(), None);
    assert_eq!(panel.remote_host_note(), None);
    assert_eq!(
        panel.remote_host_refusal(&BrowserCommand::Input(BrowserInput::MousePress {
            x: 1.0,
            y: 1.0,
            button: browserctl_core::BrowserButton::Left,
            click_count: 1,
            buttons: 1,
            modifiers: BrowserModifiers::none(),
        })),
        None,
        "a local panel takes the pointer of the person"
    );
    assert_eq!(
        panel.backend_capabilities(),
        BackendKind::ChromiumCdp.capabilities(),
        "a local panel keeps the capabilities of its own backend"
    );
    assert_eq!(panel.backend(), BrowserConfig::default().backend);
}

#[test]
fn the_actor_of_the_person_is_a_horizon_identity_that_no_agent_uses() {
    assert_eq!(PANEL_ACTOR, "horizon:person:browser-panel");
    assert!(
        browserctl_control::manifest::actor_is_workspace_scoped(PANEL_ACTOR),
        "a profile host takes only a horizon identity"
    );
    let agent = "horizon:workspace-a/agent-1";
    assert_ne!(PANEL_ACTOR, agent, "the page of the person is not the page of an agent");
    assert!(
        !agent.starts_with("horizon:person:"),
        "no agent identity uses the reserved person prefix"
    );
}

/// A page of a profile host belongs to one engine of one actor, so the page of
/// the old channel must close before the page of its replacement is created.
/// Without that order the host refuses the retry of a panel as a second page.
#[test]
fn a_replacement_channel_closes_the_page_of_the_old_one_before_it_creates_its_own() {
    let script = Script::new();
    let frames = Arc::new(crate::browser::FrameSlot::new());
    let page = || HostPage {
        url: Some("https://example.test/".to_string()),
        profile: Some("mail".to_string()),
    };
    let channel = || {
        let (client, peer) = UnixStream::pair().expect("socket pair");
        let responder = script.clone();
        std::thread::spawn(move || answer(peer, &responder));
        peer_opener(Box::new(SocketChannel(Some(client))))
    };

    let first = HostView::start(channel(), page(), BackendKind::ChromiumCdp, Arc::clone(&frames));
    script.wait_for("browser_create");
    let _second = HostView::start_after(
        Some(first),
        channel(),
        page(),
        BackendKind::ChromiumCdp,
        Arc::clone(&frames),
    );
    script.wait_until("browser_create", |calls| {
        calls.iter().filter(|call| call.starts_with("browser_create ")).count() == 2
    });

    let calls = script.tools();
    let closed = calls.iter().position(|tool| tool == "browser_close");
    let created_again = calls.iter().filter(|tool| *tool == "browser_create").count();
    assert_eq!(created_again, 2, "the replacement created one page: {calls:?}");
    let second_create = calls
        .iter()
        .enumerate()
        .filter(|(_, tool)| *tool == "browser_create")
        .nth(1)
        .map(|(index, _)| index);
    assert!(closed.is_some(), "the page of the old channel closed: {calls:?}");
    assert!(
        closed < second_create,
        "the old page closes before the new one is created: {calls:?}"
    );
}

#[test]
fn contract_viewport_bounds_match_browserctl_protocol_resize_validation() {
    let resize = |viewport: Option<[u32; 2]>| browserctl_protocol::BrowserControlAction::Resize {
        viewport,
        timeout_millis: 1_000,
    };
    for (viewport, valid) in [
        (None, true),
        (Some([MIN_VIEWPORT_AXIS - 1, 600]), false),
        (Some([MIN_VIEWPORT_AXIS, MIN_VIEWPORT_AXIS]), true),
        (Some([900, 600]), true),
        (Some([MAX_VIEWPORT_AXIS, MAX_VIEWPORT_AXIS]), true),
        (Some([MAX_VIEWPORT_AXIS + 1, 600]), false),
    ] {
        assert_eq!(resize(viewport).validate().is_ok(), valid, "{viewport:?}");
    }
    assert_eq!(clamp_viewport([177, 110]), [MIN_VIEWPORT_AXIS, MIN_VIEWPORT_AXIS]);
    assert_eq!(clamp_viewport([900, 600]), [900, 600]);
    assert_eq!(clamp_viewport([12_000, 9_000]), [MAX_VIEWPORT_AXIS, MAX_VIEWPORT_AXIS]);
}

#[test]
fn a_panel_of_a_host_asks_the_smallest_viewport_that_its_contract_accepts() {
    assert_eq!(
        host_panel_without_channel().requested_viewport((177, 110)),
        (MIN_VIEWPORT_AXIS, MIN_VIEWPORT_AXIS),
        "an area below the range asks for the narrowest axis, and the panel scales the frame down"
    );
}

#[test]
fn a_panel_of_a_host_asks_its_own_area_inside_the_range_of_the_contract() {
    assert_eq!(host_panel_without_channel().requested_viewport((900, 600)), (900, 600));
}

#[test]
fn a_panel_of_a_host_asks_the_largest_viewport_that_its_contract_accepts() {
    assert_eq!(
        host_panel_without_channel().requested_viewport((12_000, 9_000)),
        (MAX_VIEWPORT_AXIS, MAX_VIEWPORT_AXIS),
        "an area above the range asks for the widest axis"
    );
}

#[test]
fn a_local_panel_asks_the_size_of_its_area_as_it_is() {
    assert_eq!(
        BrowserPanelState::inert().requested_viewport((177, 110)),
        (177, 110),
        "a local page takes the size of the panel body without a range of the contract"
    );
}

#[test]
fn a_resize_below_the_contract_range_is_clamped_before_it_reaches_the_host() {
    let script = Script::new();
    let mut panel = panel(&script);
    assert_eq!(settled(&mut panel), BrowserStatus::Ready);
    assert!(panel.try_send(BrowserCommand::SetViewport {
        width: 177,
        height: 110,
    }));
    script.wait_for("browser_resize");
    assert_eq!(
        script.arguments("browser_resize"),
        Some(json!({
            "panel_id": PAGE,
            "width": MIN_VIEWPORT_AXIS,
            "height": MIN_VIEWPORT_AXIS,
        }))
    );
}
