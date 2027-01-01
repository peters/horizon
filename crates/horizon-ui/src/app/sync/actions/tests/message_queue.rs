//! An away device reads and changes the messages that wait on the home (`SYNC-250`).

use egui::Context;
use horizon_conversation::AssetRef;
use horizon_core::sync::{
    SyncBoardAction, SyncBoardActionKind, SyncInputOutcome, SyncMessageQueueAction, SyncMessageQueueOperation,
};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, Terminal};

use super::{setup_away_fit_mirror, test_app};
use crate::app::HorizonApp;

fn action(panel_id: &str, operation: SyncMessageQueueOperation, message_id: u64) -> SyncBoardAction {
    SyncBoardAction {
        action: Some(SyncBoardActionKind::MessageQueue(SyncMessageQueueAction {
            panel_id: panel_id.into(),
            operation: operation as i32,
            message_id,
        })),
    }
}

/// A panel of Codex whose screen shows `rows`.
fn codex_panel(app: &mut HorizonApp, rows: &str) -> (PanelId, String) {
    let workspace = app.board.ensure_workspace();
    let (terminal, _) = Terminal::spawn_synced_mirror(20, 80, 100);
    terminal.feed_static_bytes(format!("\x1b[?2004h\x1b[2J\x1b[H{}", rows.replace('\n', "\r\n")).as_bytes());
    let id = PanelId(41);
    let panel = Panel::from_content(id, workspace, PanelKind::Codex, PanelContent::Terminal(terminal));
    let local_id = panel.local_id.clone();
    app.board.panels.push(panel);
    app.board.workspace_mut(workspace).expect("workspace").add_panel(id);
    (id, local_id)
}

fn queue(app: &mut HorizonApp, id: PanelId, text: &str, attachments: Vec<AssetRef>) -> u64 {
    let panel = app.board.panel_mut(id).expect("panel");
    panel
        .enqueue_home_message(text.into(), attachments, None)
        .expect("the message waits")
}

const WORKS: &str =
    "› Count the locks.\n\n◦ Counting (9s • \x1b[1mesc\x1b[0m to interrupt)\n\n›\n\n  gpt-5.5 low · /work\n";

#[test]
fn home_publishes_its_messages_and_a_device_deletes_one_of_them() {
    let ctx = Context::default();
    let (_temp, mut app) = test_app();
    let (id, local_id) = codex_panel(&mut app, WORKS);
    let first = queue(&mut app, id, "Use blue\nfor the gates", Vec::new());
    let second = queue(&mut app, id, "Like this", vec![AssetRef::new("/srv/gate.png")]);

    let published = |app: &mut HorizonApp| {
        let panel = app.board.panel(id).expect("panel");
        let mut budget = 1_000;
        crate::app::sync::message_queue::published_message_queue(panel, &mut budget)
    };
    let messages = published(&mut app).expect("two messages").messages;
    assert_eq!(messages.len(), 2);
    assert_eq!((messages[0].message_id, messages[1].message_id), (first, second));
    assert_eq!(messages[0].text, "Use blue\nfor the gates", "the whole text, for Edit");
    assert_eq!((messages[0].file_count, messages[1].file_count), (0, 1));

    let (outcome, detail) = app.execute_inbound_board_action(
        &ctx,
        "away-1",
        action(&local_id, SyncMessageQueueOperation::Delete, first),
    );
    assert_eq!(outcome, SyncInputOutcome::Delivered, "{detail}");
    let messages = published(&mut app).expect("one message").messages;
    assert_eq!(
        messages.iter().map(|item| item.message_id).collect::<Vec<_>>(),
        [second]
    );

    // The same request again, and a message that already went out, change nothing.
    for operation in [SyncMessageQueueOperation::Delete, SyncMessageQueueOperation::SendNow] {
        let (outcome, detail) = app.execute_inbound_board_action(&ctx, "away-1", action(&local_id, operation, first));
        assert_eq!(outcome, SyncInputOutcome::PromptStale);
        assert_eq!(detail, "this message already went to the agent");
    }
    assert_eq!(published(&mut app).expect("still there").messages.len(), 1);

    let delete = action(&local_id, SyncMessageQueueOperation::Delete, second);
    assert_eq!(
        app.execute_inbound_board_action(&ctx, "away-1", delete).0,
        SyncInputOutcome::Delivered
    );
    assert_eq!(published(&mut app), None, "an empty queue is not published");
}

#[test]
fn home_finds_no_queue_in_a_missing_panel_or_in_a_mirror_of_another_home() {
    let (ctx, _tmp, mut app, mirror) = setup_away_fit_mirror("home-queue-mirror.db");
    let mirror_local = app.board.panel(mirror).expect("mirror").local_id.clone();
    for panel_id in ["p-missing", mirror_local.as_str()] {
        let send = action(panel_id, SyncMessageQueueOperation::SendNow, 7);
        let (outcome, _) = app.execute_inbound_board_action(&ctx, "away-1", send);
        assert_eq!(outcome, SyncInputOutcome::TargetMissing, "{panel_id}");
    }
}
