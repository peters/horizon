//! The link of a device can go down directly behind the text of a message. With the text and its Enter in two inputs,
//! the text then stands in the input field of the agent and nothing submits it. With one input it does not (SYNC-183).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use horizon_core::sync::{SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, SyncPublisher, SyncWorkspaceSummary};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, HubHandle, start_hub, unix_now_ms};
use horizon_sync_protocol::{ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, InputOutcome};
use tempfile::TempDir;

use crate::publisher_pty::{FaultProxy, Ws, connect_client, issue, ms, recv_until, send_env, start_pub};

const TEXT: &str = "Check the sample parcel";

/// A program with the input field of an agent. It keeps each paste in the field and shows it as sent at an Enter.
const AGENT: &str = r#"
stty raw -echo
esc=$(printf '\033')
enter=$(printf '\r')
draft=
sent=
while :; do
    printf '\033[H\033[2J⏺ All done.\r\n%s\r\n' "$sent"
    printf '────────────────────────────────────────\r\n❯ %s\r\n' "$draft"
    printf '────────────────────────────────────────\r\n  ? for shortcuts\r\n'
    bytes=$(dd bs=4096 count=1 2>/dev/null)
    [ -n "$bytes" ] || exit
    case $bytes in
    *"$esc[200~"*)
        text=${bytes#*"[200~"}
        draft=$draft${text%%"$esc[201~"*}
        ;;
    esac
    case $bytes in
    *"$enter")
        sent="$sent (sent: $draft)"
        draft=
        ;;
    esac
done
"#;

/// A hub, a home behind a link that can go down, and an agent in a terminal of the home.
struct Lab {
    agent: Terminal,
    publisher: SyncPublisher,
    home_link: FaultProxy,
    hub: HubHandle,
    away_token: String,
    _files: TempDir,
}

impl Lab {
    fn start() -> Self {
        let files = tempfile::tempdir().expect("tempdir");
        let config = HubConfig::new("127.0.0.1:0".parse().expect("addr"), files.path().join("hub.sqlite"));
        let hub = start_hub(&config).expect("start hub");
        let home_link = FaultProxy::start(hub.local_addr());
        let publisher = start_pub(home_link.0, &issue(&hub, "dev-node", DeviceRole::Full, "node-a"));
        let agent = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), AGENT.into()],
            cwd: None,
            rows: 24,
            cols: 80,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 50,
            window_id: 7,
            replay_bytes: Vec::new(),
            env: HashMap::new(),
            kitty_keyboard: false,
        })
        .expect("spawn the agent");
        let mut lab = Self {
            away_token: issue(&hub, "dev-away", DeviceRole::Full, ""),
            agent,
            publisher,
            home_link,
            hub,
            _files: files,
        };
        assert!(lab.shows("? for shortcuts", ms(10_000)), "the agent draws its field");
        lab.publisher.set_catalog(SyncNodeCatalog {
            workspaces: vec![SyncWorkspaceSummary {
                workspace_id: "ws-a".into(),
                name: "Main".into(),
                ..SyncWorkspaceSummary::default()
            }],
            panels: vec![SyncPanelRegistration::new(
                "pa-1",
                "ws-a",
                "Agent",
                SyncPanelKind::Claude,
                Some(lab.agent.sync_handle()),
            )],
            ..SyncNodeCatalog::default()
        });
        lab
    }

    fn connect_away_device(&self) -> Ws {
        connect_client(self.hub.local_addr(), &self.away_token, "dev-away", DeviceRole::Full)
    }

    fn screen(&mut self) -> String {
        self.agent.process_events();
        self.agent.last_lines_text(24)
    }

    fn shows(&mut self, text: &str, time: Duration) -> bool {
        let deadline = Instant::now() + time;
        while !self.screen().contains(text) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(ms(5));
        }
        true
    }
}

fn message(submit: bool) -> EnvelopePayload {
    EnvelopePayload::ClientInput(ClientInput {
        device_id: "dev-away".into(),
        input_seq: 1,
        target_node_id: "node-a".into(),
        target_panel_id: "pa-1".into(),
        created_at_ms: unix_now_ms(),
        payload: Some(ClientInputPayload::RawBytes(
            format!("\x1b[200~{TEXT}\x1b[201~").into_bytes(),
        )),
        submit,
        ..ClientInput::default()
    })
}

/// The result of the message. The hub sends it again until the device confirms it, so each copy must say the same.
fn result(away: &mut Ws, time: Duration) -> Option<InputOutcome> {
    let mut found = Vec::new();
    while let Some(EnvelopePayload::InputStatus(status)) =
        recv_until(away, time, |payload| matches!(payload, EnvelopePayload::InputStatus(_)))
    {
        assert_eq!(status.input_seq, 1);
        found.push(status.outcome());
    }
    found.dedup();
    assert!(found.len() < 2, "{found:?}");
    found.pop()
}

#[test]
fn sync_link_cut_behind_a_text_costs_the_enter_of_two_inputs_and_not_of_one() {
    for submit in [false, true] {
        let mut lab = Lab::start();
        let mut away = lab.connect_away_device();
        let message = message(submit);
        send_env(&mut away, message.clone());
        assert!(lab.shows(TEXT, ms(10_000)), "the text arrives");
        drop(away);

        let time = if submit { ms(10_000) } else { ms(1_500) };
        assert_eq!(lab.shows("(sent: ", time), submit, "{}", lab.screen());

        // The device does not know the result, so it sends the same input again.
        let mut away = lab.connect_away_device();
        send_env(&mut away, message);
        assert_eq!(result(&mut away, ms(1_000)), Some(InputOutcome::Delivered));
        let screen = lab.screen();
        assert_eq!(screen.matches(TEXT).count(), 1, "{screen}");
        assert_eq!(screen.matches("(sent: ").count(), usize::from(submit), "{screen}");
    }
}

#[test]
fn sync_text_with_its_enter_goes_out_once_when_the_link_of_the_home_goes_down_in_between() {
    let mut lab = Lab::start();
    let mut away = lab.connect_away_device();
    send_env(&mut away, message(true));
    assert!(lab.shows(TEXT, ms(10_000)), "the text arrives");
    lab.home_link.set_down(true);
    assert!(lab.shows("(sent: ", ms(10_000)), "{}", lab.screen());
    lab.home_link.set_down(false);

    // The hub has no result, so it sends the input to the home again.
    assert_eq!(result(&mut away, ms(3_000)), Some(InputOutcome::Delivered));
    let screen = lab.screen();
    assert_eq!(screen.matches(TEXT).count(), 1, "{screen}");
    assert_eq!(screen.matches("(sent: ").count(), 1, "{screen}");
}
