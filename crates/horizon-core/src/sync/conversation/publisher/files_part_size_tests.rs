//! The part size of a sent file through the publisher: real file reads and real acknowledgements,
//! with a clock that the test moves.

use horizon_conversation::{Inline, InlineStyle};

use super::*;
use crate::TerminalSpawnOptions;

const KIB: usize = 1024;
const REQUEST_ID: u64 = 1;

/// A 2 MiB file in transfer. The first part is sent at `now`.
struct Transfer {
    publisher: ConversationPublisher,
    registration: SyncPanelRegistration,
    now: Instant,
    seq: u32,
    _terminal: Terminal,
    _home: TempDir,
}

fn live_terminal(dir: &Path) -> Terminal {
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "exec cat".into()],
        cwd: Some(dir.to_path_buf()),
        rows: 24,
        cols: 80,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 200,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn test terminal")
}

fn text_block(line: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])]),
    }
}

impl Transfer {
    fn start(text: &str) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let home = tmp.path().join("home");
        let work = home.join("tide-pool");
        fs::create_dir_all(&work).expect("work");
        fs::write(work.join("large.bin"), vec![0x5a; 2 * KIB * KIB]).expect("write");

        let sent_file = make_doc(
            1,
            vec![sent_file_embed("large.bin", other_file_kind())],
            vec![AssetRef::new("large.bin")],
        );
        let mut doc = (*sent_file).clone();
        doc.blocks.push(text_block(11, text));
        let (mut publisher, epoch) = make_publisher_with_doc(&home, 256 * KIB, vec![Arc::new(doc)]);

        let terminal = live_terminal(&work);
        let mut registration = make_reg(Some(work));
        let handle = terminal.sync_handle();
        let state = publisher.panels.get_mut(PANEL).expect("panel");
        state.term_id = handle.output_wake.instance_id();
        // The document of the test stays: the publisher builds no document from the empty terminal.
        state.last_submitted_gen = Some(handle.output_wake.generation());
        registration.terminal = Some(handle);

        let now = Instant::now();
        let request = request_msg(epoch, 1, 10, 0, REQUEST_ID, MAX_CONVERSATION_FILE_BYTES);
        let first = submit_and_wait_first_chunk(&mut publisher, &registration, &request, now);
        assert_eq!(first.outcome, ConversationFileOutcome::Ok as i32);
        assert_eq!(first.data.len(), 64 * KIB);
        Self {
            publisher,
            registration,
            now,
            seq: 0,
            _terminal: terminal,
            _home: tmp,
        }
    }

    /// The messages of one step of the publisher.
    fn step(&mut self) -> Vec<EnvelopePayload> {
        let wake: RepaintHook = Arc::new(|| {});
        self.publisher.step(NODE, &[&self.registration], &wake, self.now).0
    }

    /// Acknowledge the part in flight after `elapsed`. Returns the size of the next part.
    fn ack_after(&mut self, elapsed: Duration) -> usize {
        self.now += elapsed;
        let ack = ConversationFileChunkAck {
            node_id: NODE.into(),
            panel_id: PANEL.into(),
            request_id: REQUEST_ID,
            subscriber_id: SUB,
            seq: self.seq,
        };
        let Some(EnvelopePayload::ConversationFileChunk(chunk)) =
            self.publisher.handle_file_chunk_ack(NODE, &ack, self.now)
        else {
            panic!("expected the part after {}", self.seq);
        };
        assert_eq!(chunk.outcome, ConversationFileOutcome::Ok as i32);
        self.seq = chunk.seq;
        chunk.data.len()
    }
}

#[test]
fn sync_file_parts_follow_the_time_of_their_acknowledgements() {
    let quick = Duration::from_millis(300);
    let slow = Duration::from_secs(3);
    let mut transfer = Transfer::start("short");

    let sizes: Vec<usize> = [quick, quick, slow, slow]
        .into_iter()
        .map(|elapsed| transfer.ack_after(elapsed) / KIB)
        .collect();
    assert_eq!(sizes, [128, 256, 128, 64]);

    let after_slow: Vec<usize> = (0..8).map(|_| transfer.ack_after(quick) / KIB).collect();
    assert_eq!(after_slow, [64, 64, 64, 64, 64, 64, 64, 128]);
}

#[test]
fn sync_file_parts_do_not_use_the_time_beside_a_large_document_of_the_same_subscriber() {
    let quick = Duration::from_millis(300);
    let mut transfer = Transfer::start(&"text ".repeat(8 * KIB));
    assert_eq!(transfer.ack_after(quick), 128 * KIB);

    let panel = transfer.publisher.panels.get_mut(PANEL).expect("panel");
    panel.subscribers.get_mut(&SUB).expect("subscriber").needs_full = true;
    let sent = transfer.step();
    assert!(
        sent.iter().any(|p| matches!(p, EnvelopePayload::ConversationFull(_))),
        "the step must send the document"
    );

    // The part in flight and the next part change nothing. The part after them counts again.
    assert_eq!(transfer.ack_after(Duration::from_secs(5)), 128 * KIB);
    assert_eq!(transfer.ack_after(Duration::from_secs(5)), 128 * KIB);
    assert_eq!(transfer.ack_after(quick), 256 * KIB);
}

#[test]
fn sync_file_parts_do_not_use_the_time_beside_a_large_change_in_parts() {
    let quick = Duration::from_millis(300);
    let mut transfer = Transfer::start("short");
    transfer.step();
    assert_eq!(transfer.ack_after(quick), 128 * KIB);

    let panel = transfer.publisher.panels.get_mut(PANEL).expect("panel");
    let mut doc = ConversationDocument::clone(panel.current_doc.as_ref().expect("document"));
    doc.revision += 1;
    doc.blocks
        .extend((12..36).map(|line| text_block(line, &"text ".repeat(KIB / 5))));
    panel.record_source_document(Arc::new(doc), None, None);
    let sent = transfer.step();
    assert!(sent.len() > 1, "the change must go in parts");
    assert!(sent.iter().all(|part| part.encoded_len() < 16 * KIB));

    assert_eq!(transfer.ack_after(Duration::from_secs(5)), 128 * KIB);
    assert_eq!(transfer.ack_after(Duration::from_secs(5)), 128 * KIB);
    assert_eq!(transfer.ack_after(quick), 256 * KIB);
}

#[test]
fn sync_file_parts_ignore_a_large_document_of_another_subscriber() {
    let mut transfer = Transfer::start("short");
    let picture = |subscriber_id| {
        EnvelopePayload::ConversationPictureChunk(horizon_sync_protocol::ConversationPictureChunk {
            subscriber_id,
            data: vec![0; 64 * KIB],
            ..Default::default()
        })
    };
    transfer.publisher.files.note_sent_messages(&[picture(SUB + 1)]);
    assert_eq!(transfer.ack_after(Duration::from_millis(300)), 128 * KIB);
    transfer.publisher.files.note_sent_messages(&[picture(SUB)]);
    assert_eq!(transfer.ack_after(Duration::from_millis(300)), 128 * KIB);
}
