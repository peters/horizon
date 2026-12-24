//! The home can hold the terminal input of a panel by itself while it types into that panel (SYNC-123). Each way in
//! which the hold can end must deliver the input of the away device one time and in order, or refuse it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    PanelInputHold, PanelInputHoldState, SyncDeviceRole, SyncInputOutcome, SyncNodeCatalog, SyncPanelKind,
    SyncPanelRegistration, SyncPublisher, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
    SyncWorkspaceSummary,
};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, HubHandle, start_hub};
use horizon_sync_protocol::{ClientInputPayload, DEFAULT_INPUT_TTL_MS, DeviceRole};
use tempfile::TempDir;

use crate::publisher_pty::{FaultProxy, issue, ms, start_pub};

const PANEL: &str = "pa-agent";
const LIMIT: Duration = ms(8_000);
/// Longer than the publisher needs to write an input that nothing holds.
const QUIET: Duration = ms(400);

fn wait_until(what: &str, mut is_true: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !is_true() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(ms(10));
    }
}

/// A hub, a home behind a link that can go down, a shell in a panel of the home, and an away device.
struct Lab {
    shell: Terminal,
    publisher: SyncPublisher,
    away: SyncSubscriber,
    home_link: FaultProxy,
    home_token: String,
    _hub: HubHandle,
    _files: TempDir,
}

impl Lab {
    fn start() -> Self {
        let files = tempfile::tempdir().expect("tempdir");
        let mut config = HubConfig::new("127.0.0.1:0".parse().expect("addr"), files.path().join("hub.sqlite"));
        config.flush_interval = ms(25);
        let hub = start_hub(&config).expect("start hub");
        let home_link = FaultProxy::start(hub.local_addr());
        let home_token = issue(&hub, "dev-node", DeviceRole::Full, "node-a");
        let publisher = start_pub(home_link.0, &home_token);
        let mut away = SyncSubscriberConfig::new(
            &format!("ws://{}/sync", hub.local_addr()),
            SyncSubscriberAuth::bearer(&issue(&hub, "dev-away", DeviceRole::Full, "")),
            files.path().join("away.sqlite"),
            "dev-away",
            "Away",
            SyncDeviceRole::Full,
        );
        away.poll_interval = ms(15);
        let mut lab = Self {
            shell: spawn_shell(),
            publisher,
            away: SyncSubscriber::start(away).expect("start away device"),
            home_link,
            home_token,
            _hub: hub,
            _files: files,
        };
        wait_until("the shell starts", || lab.screen().contains("READY"));
        lab.publisher.set_catalog(lab.catalog(true));
        wait_until("the away device sees the panel", || lab.away_sees_panel());
        lab
    }

    fn catalog(&self, has_panel: bool) -> SyncNodeCatalog {
        let shell = Some(self.shell.sync_handle());
        let panel = SyncPanelRegistration::new(PANEL, "ws-a", "Agent", SyncPanelKind::Claude, shell);
        SyncNodeCatalog {
            workspaces: vec![SyncWorkspaceSummary {
                workspace_id: "ws-a".into(),
                name: "Main".into(),
                ..SyncWorkspaceSummary::default()
            }],
            panels: if has_panel { vec![panel] } else { Vec::new() },
            ..SyncNodeCatalog::default()
        }
    }

    fn away_sees_panel(&self) -> bool {
        let board = self.away.board_summary();
        board.is_some_and(|board| board.panels.iter().any(|panel| panel.panel_id == PANEL))
    }

    fn screen(&mut self) -> String {
        self.shell.process_events();
        self.shell.last_lines_text(12)
    }

    fn hold(&self) -> PanelInputHold {
        let hold = self.publisher.hold_panel_input(PANEL);
        wait_until("the publisher gives the hold", || {
            hold.state() == PanelInputHoldState::Active
        });
        hold
    }

    /// The away device sends a line that prints `mark` each time that the shell runs it.
    fn send(&self, mark: &str) -> u64 {
        let line = ClientInputPayload::RawBytes(format!("printf '{mark}\\n'\n").into_bytes());
        self.away
            .enqueue_input("node-a", PANEL, line, DEFAULT_INPUT_TTL_MS)
            .expect("send line")
    }

    fn outcome(&self, seq: u64) -> Option<SyncInputOutcome> {
        let mut records = self.away.input_records().into_iter();
        records.find(|record| record.input_seq == seq)?.outcome
    }

    fn assert_waits(&mut self, inputs: &[u64], marks: &[&str]) {
        std::thread::sleep(QUIET);
        let screen = self.screen();
        assert!(!marks.iter().any(|mark| screen.contains(mark)), "{screen}");
        assert!(inputs.iter().all(|seq| self.outcome(*seq).is_none()));
    }

    fn assert_all(&self, inputs: &[u64], outcome: SyncInputOutcome) {
        wait_until("each input has its result", || {
            inputs.iter().all(|seq| self.outcome(*seq) == Some(outcome))
        });
    }

    /// The screen shows exactly `marks`, each one time and in this order.
    fn assert_printed(&mut self, marks: &[&str]) {
        let last = marks.last().expect("a mark");
        wait_until("the last line ran", || self.screen().contains(last));
        std::thread::sleep(QUIET);
        let screen = self.screen();
        let lines: Vec<_> = screen
            .lines()
            .map(str::trim)
            .filter(|line| line.ends_with("-MARK"))
            .collect();
        assert_eq!(lines, marks, "{screen}");
    }
}

fn spawn_shell() -> Terminal {
    let script = "stty -echo; printf 'READY\\n'; while IFS= read -r c; do eval \"$c\"; done";
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        rows: 12,
        cols: 60,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 50,
        window_id: 7,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn shell")
}

#[test]
fn input_of_an_away_device_waits_while_the_home_types_and_then_arrives_in_order() {
    let mut lab = Lab::start();
    // The home types a line in two parts. Without a hold, the line of the away device lands between them.
    lab.shell.write_input(b"printf 'HOME");
    let first = lab.send("FIRST-MARK");
    lab.assert_all(&[first], SyncInputOutcome::Delivered);
    lab.shell.write_input(b"-MARK\\n'\n");
    std::thread::sleep(QUIET);
    assert!(!lab.screen().lines().any(|line| line.trim() == "HOME-MARK"));

    let mut lab = Lab::start();
    let hold = lab.hold();
    lab.shell.write_input(b"printf 'HOME");
    let inputs = [lab.send("FIRST-MARK"), lab.send("SECOND-MARK")];
    lab.assert_waits(&inputs, &["FIRST-MARK", "SECOND-MARK"]);
    lab.shell.write_input(b"-MARK\\n'\n");
    drop(hold);
    lab.assert_all(&inputs, SyncInputOutcome::Delivered);
    lab.assert_printed(&["HOME-MARK", "FIRST-MARK", "SECOND-MARK"]);

    let after = lab.send("AFTER-MARK");
    lab.assert_all(&[after], SyncInputOutcome::Delivered);
    lab.assert_printed(&["HOME-MARK", "FIRST-MARK", "SECOND-MARK", "AFTER-MARK"]);
}

#[test]
fn input_that_waits_arrives_one_time_when_the_hold_ends_during_or_after_a_lost_link() {
    for ends_offline in [true, false] {
        let mut lab = Lab::start();
        let hold = lab.hold();
        let first = lab.send("FIRST-MARK");
        lab.assert_waits(&[first], &["FIRST-MARK"]);

        lab.home_link.set_down(true);
        wait_until("the home sees the lost link", || !lab.publisher.is_online());
        let second = lab.send("SECOND-MARK");
        let mut hold = Some(hold);
        if ends_offline {
            hold = None;
            std::thread::sleep(QUIET);
        }
        lab.home_link.set_down(false);
        wait_until("the home connects again", || lab.publisher.is_online());
        if hold.is_some() {
            lab.assert_waits(&[first, second], &["FIRST-MARK", "SECOND-MARK"]);
        }
        drop(hold);
        lab.assert_all(&[first, second], SyncInputOutcome::Delivered);
        lab.assert_printed(&["FIRST-MARK", "SECOND-MARK"]);
    }
}

#[test]
fn the_home_gets_a_hold_while_the_link_is_down() {
    let mut lab = Lab::start();
    lab.home_link.set_down(true);
    wait_until("the home sees the lost link", || !lab.publisher.is_online());
    let hold = lab.hold();
    let input = lab.send("FIRST-MARK");
    lab.home_link.set_down(false);
    wait_until("the home connects again", || lab.publisher.is_online());
    lab.assert_waits(&[input], &["FIRST-MARK"]);
    drop(hold);
    lab.assert_all(&[input], SyncInputOutcome::Delivered);
    lab.assert_printed(&["FIRST-MARK"]);
}

#[test]
fn input_that_waits_for_a_closed_panel_or_a_stopped_terminal_is_answered_as_not_delivered() {
    for closes_panel in [true, false] {
        let mut lab = Lab::start();
        let hold = lab.hold();
        let inputs = [lab.send("FIRST-MARK"), lab.send("SECOND-MARK")];
        lab.assert_waits(&inputs, &["FIRST-MARK", "SECOND-MARK"]);
        if closes_panel {
            lab.publisher.set_catalog(lab.catalog(false));
        } else {
            assert!(lab.shell.shutdown_with_timeout(ms(2_000)), "the terminal stops");
        }
        drop(hold);
        lab.assert_all(&inputs, SyncInputOutcome::TargetMissing);
        let screen = lab.screen();
        assert!(!screen.contains("-MARK"), "{screen}");
    }
}

#[test]
fn input_that_waits_while_the_program_of_the_panel_ends_is_answered_as_not_delivered() {
    let mut lab = Lab::start();
    let hold = lab.hold();
    let input = lab.send("FIRST-MARK");
    lab.shell.write_input(b"exit\n");
    wait_until("the program ends", || {
        lab.shell.process_events();
        lab.shell.child_exited()
    });
    lab.assert_waits(&[input], &["FIRST-MARK"]);
    drop(hold);
    lab.assert_all(&[input], SyncInputOutcome::TargetMissing);
}

#[test]
fn input_that_expires_during_a_hold_never_reaches_the_panel() {
    let mut lab = Lab::start();
    let hold = lab.hold();
    let line = ClientInputPayload::RawBytes(b"printf 'LATE-MARK\\n'\n".to_vec());
    let late = lab.away.enqueue_input("node-a", PANEL, line, 300).expect("send line");
    std::thread::sleep(ms(800));
    drop(hold);
    lab.assert_all(&[late], SyncInputOutcome::Expired);
    let after = lab.send("AFTER-MARK");
    lab.assert_all(&[after], SyncInputOutcome::Delivered);
    lab.assert_printed(&["AFTER-MARK"]);
}

#[test]
fn a_stopped_publisher_ends_the_hold_and_the_next_one_delivers_the_input() {
    let mut lab = Lab::start();
    let hold = lab.hold();
    let inputs = [lab.send("FIRST-MARK"), lab.send("SECOND-MARK")];
    lab.assert_waits(&inputs, &["FIRST-MARK", "SECOND-MARK"]);
    assert!(lab.publisher.shutdown(ms(2_000)));
    assert_eq!(hold.state(), PanelInputHoldState::Ended);
    let late = lab.publisher.hold_panel_input(PANEL);
    assert_eq!(late.state(), PanelInputHoldState::Ended);

    lab.publisher = start_pub(lab.home_link.0, &lab.home_token);
    lab.publisher.set_catalog(lab.catalog(true));
    lab.assert_all(&inputs, SyncInputOutcome::Delivered);
    lab.assert_printed(&["FIRST-MARK", "SECOND-MARK"]);
}
