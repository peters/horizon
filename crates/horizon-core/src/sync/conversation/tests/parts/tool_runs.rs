//! A long tool run goes in pieces (SYNC-205). The device shows the run of the source document after
//! each change, and no message has a piece that did not change.

use std::ops::Range;

use horizon_conversation::ToolCall;

use super::*;
use crate::sync::conversation::receiver::RemoteConversationStatus;

/// Call `n` of a session, with a result of `bytes` bytes. No two calls are equal.
fn call(n: usize, bytes: usize) -> ToolCall {
    ToolCall {
        name: "Bash".to_owned(),
        argument: format!("step {n}"),
        preview: vec!["x".repeat(bytes)],
    }
}

fn run(id: u64, calls: Range<usize>, bytes: usize) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::ToolRun(calls.map(|n| call(n, bytes)).collect()),
    }
}

fn picture(id: u64) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Embed(Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new(format!("/home/demo/picture-{id}.png")),
            width: 0,
            height: 0,
            fallback: "picture".to_owned(),
        })]),
    }
}

/// What the person sees: the document with its runs joined.
fn view(mirror: &RemoteConversationState) -> Arc<ConversationDocument> {
    let RemoteConversationStatus::Document(document) = mirror.snapshot().status else {
        panic!("no document");
    };
    document
}

/// Number of each call in the order of the document.
fn call_numbers(document: &ConversationDocument) -> Vec<usize> {
    let calls = document.blocks.iter().flat_map(|block| match &block.body {
        BlockBody::ToolRun(calls) => calls.as_slice(),
        _ => &[],
    });
    calls
        .map(|call| call.argument["step ".len()..].parse().expect("a number"))
        .collect()
}

fn lines(document: &ConversationDocument) -> Vec<u64> {
    document.blocks.iter().map(|block| block.id.line()).collect()
}

/// Line and run number of each block that a delta adds or replaces.
fn upserts(message: &EnvelopePayload) -> Vec<(u64, u64)> {
    let blocks = &delta(message).upsert_blocks;
    blocks.iter().map(|block| (block.id, block.run)).collect()
}

/// The messages as they come through a hub that does not know the number.
fn without_numbers(messages: &[EnvelopePayload]) -> Vec<EnvelopePayload> {
    let mut messages = messages.to_vec();
    for message in &mut messages {
        let blocks = match message {
            EnvelopePayload::ConversationFull(full) => &mut full.blocks,
            EnvelopePayload::ConversationDelta(delta) => &mut delta.upsert_blocks,
            other => panic!("not a document: {other:?}"),
        };
        for block in blocks {
            block.run = 0;
        }
    }
    messages
}

/// Show `new` and give the messages to the device. The view must then be `new`.
fn show(home: &mut Home, mirror: &mut RemoteConversationState, new: &ConversationDocument) -> Vec<EnvelopePayload> {
    home.show(new.clone());
    let messages = home.step();
    apply(mirror, messages.iter().cloned());
    assert_eq!(*view(mirror), numbered(new, mirror.last_revision()));
    messages
}

#[test]
fn sync_a_tool_run_that_grows_sends_only_its_last_piece_again() {
    let calls = 60;
    let source = |calls: usize| {
        let blocks = vec![block_of(1, "first", 100), run(10, 0..calls, 1_000)];
        document(calls as u64, blocks)
    };
    let mut home = Home::new(source(1));
    let mut mirror = home.connect(DEVICE);
    let mut older = mirror_after(&without_numbers(&home.full(8)));
    home.unsubscribe(8);
    let mut pieces: Vec<Block> = Vec::new();
    for calls in 2..=calls {
        let messages = show(&mut home, &mut mirror, &source(calls));
        assert_eq!(messages.len(), 1);
        assert!(messages[0].encoded_len() <= PART_BYTES + 200);
        let sent = upserts(&messages[0]);
        let published = shown(&mirror);
        let last = published.blocks.last().expect("a piece").id.line();
        assert_eq!(sent.len(), 1, "one piece grows, or a new one starts: {sent:?}");
        assert_eq!(sent[0], (last, if last == 10 { 0 } else { 10 }));

        // No piece changes when a later one is there.
        let before_last = &published.blocks[..published.blocks.len() - 1];
        assert!(before_last.starts_with(&pieces));
        pieces = before_last.to_vec();

        // A device that does not know the number has each call one time and in order.
        apply(&mut older, without_numbers(&messages));
        assert_eq!(view(&older).blocks, published.blocks);
        assert_eq!(call_numbers(&view(&older)), (0..calls).collect::<Vec<_>>());
    }
    assert_eq!(lines(&shown(&mirror)), [1, 10, 18, 26, 34, 42, 50, 58, 66]);

    // The first document that a device gets has the same pieces.
    let first = home.full(9);
    assert_eq!(shown(&mirror_after(&first)).blocks, shown(&mirror).blocks);
    assert_eq!(view(&mirror_after(&first)).blocks, source(calls).blocks);
    assert_eq!(
        shown(&mirror_after(&without_numbers(&first))).blocks,
        shown(&mirror).blocks
    );
}

#[test]
fn sync_a_tool_run_of_one_piece_keeps_its_messages() {
    let source = |calls: usize| {
        let blocks = vec![
            block_of(1, "first", 100),
            run(10, 0..calls, 500),
            block_of(90, "last", 10),
        ];
        document(calls as u64, blocks)
    };
    let (old, new) = (source(14), source(15));
    let mut home = Home::new(old.clone());
    let full = home.full(DEVICE);
    let epoch = mirror_after(&full).stream_epoch();
    let expected = horizon_sync_protocol::conversation_full_chunks_from_document(NODE_ID, "p1", DEVICE, epoch, &old);
    let expected = expected
        .expect("valid")
        .into_iter()
        .map(EnvelopePayload::ConversationFull);
    assert_eq!(full, expected.collect::<Vec<_>>());

    home.show(new.clone());
    let changed = horizon_conversation::changed_blocks(&old, &new);
    let expected =
        horizon_sync_protocol::conversation_delta_from_diff(NODE_ID, "p1", DEVICE, epoch, &old, &new, &changed)
            .expect("valid")
            .expect("fits");
    let expected = EnvelopePayload::ConversationDelta(expected);
    assert!(expected.encoded_len() > PART_BYTES * 7 / 8);
    assert_eq!(home.step(), [expected]);
}

#[test]
fn sync_a_part_can_end_between_two_pieces_of_a_tool_run() {
    // The last call of the old run gets its result, and many calls come at one time.
    let old = document(1, vec![block_of(1, "first", 100), run(10, 0..20, 1_000)]);
    let mut new = document(
        2,
        vec![
            block_of(1, "first", 100),
            run(10, 0..60, 1_000),
            block_of(900, "end", 10),
        ],
    );
    let BlockBody::ToolRun(calls) = &mut new.blocks[1].body else {
        unreachable!()
    };
    calls[19].preview.push("done".to_owned());

    let mut home = Home::new(old);
    let start = home.full(DEVICE);
    home.show(new.clone());
    let parts = home.step();
    assert!(parts.len() >= 5, "{} parts", parts.len());
    let mut mirror = mirror_after(&start);
    let mut count = 20;
    for part in &parts {
        assert!(part.encoded_len() <= PART_BYTES + 200, "{} bytes", part.encoded_len());
        apply(&mut mirror, [part.clone()]);
        let view = view(&mirror);
        let calls = call_numbers(&view);
        assert!(calls.len() >= count, "a call went away");
        count = calls.len();
        assert_eq!(calls, (0..count).collect::<Vec<_>>());
        assert_eq!(view.blocks[1].id.line(), 10);
        assert!(
            view.blocks.len() == 2 || view.blocks.len() == 3 && count == 60,
            "one run"
        );
    }
    assert_eq!(*view(&mirror), numbered(&new, mirror.last_revision()));

    // A device that comes back after any of the parts gets only the pieces that it does not have.
    for received in 1..parts.len() {
        let mut mirror = mirror_after(&start);
        apply(&mut mirror, parts[..received].iter().cloned());
        home.unsubscribe(DEVICE);
        home.subscribe(DEVICE, cursor(&mirror));
        let rest = home.step();
        let bytes = |messages: &[EnvelopePayload]| messages.iter().map(EnvelopePayload::encoded_len).sum::<usize>();
        assert!(bytes(&rest) <= bytes(&parts[received..]) + 1_024);
        apply(&mut mirror, rest);
        assert_eq!(*view(&mirror), numbered(&new, mirror.last_revision()));
    }
}

#[test]
fn sync_no_part_ends_where_a_tool_run_goes_on_with_other_pieces() {
    // An earlier call gets a longer result, so each later piece starts at another call.
    let long = |bytes: usize, revision: u64| {
        let mut document = document(revision, vec![run(10, 0..60, 1_000), block_of(900, "end", 10)]);
        let BlockBody::ToolRun(calls) = &mut document.blocks[0].body else {
            unreachable!()
        };
        calls[2].preview.push("y".repeat(bytes));
        document
    };
    let (old, new) = (long(1, 1), long(3_000, 2));
    let mut home = Home::new(old);
    let mut mirror = home.connect(DEVICE);
    let before = lines(&shown(&mirror));
    home.show(new.clone());
    for part in home.step() {
        apply(&mut mirror, [part]);
        let view = view(&mirror);
        assert_eq!(call_numbers(&view), (0..60).collect::<Vec<_>>());
        assert_eq!(lines(&view), [10, 900]);
    }
    assert_eq!(*view(&mirror), numbered(&new, mirror.last_revision()));
    assert_ne!(lines(&shown(&mirror)), before, "other pieces");
}

#[test]
fn sync_no_part_ends_at_a_block_that_was_a_piece_of_a_tool_run_before() {
    // Each call has two rows. Text comes at the line 26, where the third piece starts.
    let old = document(1, vec![run(10, 0..60, 1_000), block_of(900, "end", 10)]);
    let blocks = vec![
        run(10, 0..8, 1_010),
        block_of(26, "text", 3_000),
        run(28, 9..60, 1_000),
        block_of(900, "end", 10),
    ];
    let new = document(2, blocks);
    let mut home = Home::new(old.clone());
    let mut mirror = home.connect(DEVICE);
    assert_eq!(lines(&shown(&mirror))[..4], [10, 18, 26, 34]);
    home.show(new.clone());
    for part in home.step() {
        apply(&mut mirror, [part]);
        let calls = call_numbers(&view(&mirror));
        assert!(calls == call_numbers(&old) || calls == call_numbers(&new), "{calls:?}");
    }
    assert_eq!(*view(&mirror), numbered(&new, mirror.last_revision()));
}

#[test]
fn sync_pictures_of_a_tool_run_stay_after_it_while_later_pieces_come() {
    let source = |revision: u64, calls: usize, pictures: &[u64]| {
        let mut blocks = vec![run(10, 0..calls, 1_000)];
        blocks.extend(pictures.iter().map(|line| picture(*line)));
        document(revision, blocks)
    };
    let mut home = Home::new(source(1, 12, &[]));
    let mut mirror = home.connect(DEVICE);
    assert_eq!(lines(&shown(&mirror)), [10, 18]);
    // The picture comes at a line between two pieces, and then the run grows.
    show(&mut home, &mut mirror, &source(2, 12, &[20]));
    assert_eq!(lines(&shown(&mirror)), [10, 18, 20]);
    let messages = show(&mut home, &mut mirror, &source(3, 17, &[20]));
    assert_eq!(
        messages.iter().flat_map(upserts).collect::<Vec<_>>(),
        [(18, 10), (26, 10)]
    );
    show(&mut home, &mut mirror, &source(4, 40, &[20]));
    assert_eq!(lines(&shown(&mirror)), [10, 18, 20, 26, 34, 42]);

    // The picture block has the line at which a piece starts now.
    show(&mut home, &mut mirror, &source(5, 40, &[26]));
    assert_eq!(lines(&shown(&mirror)), [10, 18, 26, 27, 35, 43]);
    show(&mut home, &mut mirror, &source(6, 41, &[]));
    assert_eq!(lines(&shown(&mirror)), [10, 18, 26, 34, 42, 50]);
}

/// Number of each call with the line of the piece that has it.
fn piece_of_each_call(document: &ConversationDocument) -> Vec<(usize, u64)> {
    let pieces = document.blocks.iter().filter_map(|block| match &block.body {
        BlockBody::ToolRun(calls) => Some((block.id.line(), calls.len())),
        _ => None,
    });
    let lines = pieces.flat_map(|(line, calls)| std::iter::repeat_n(line, calls));
    call_numbers(document).into_iter().zip(lines).collect()
}

/// The line of a piece counts from the first call that the home holds. While that call stays, each
/// call stays in its piece. When it leaves, the run has another line, and no old piece stays.
#[test]
fn sync_a_tool_run_that_loses_its_first_calls_leaves_no_old_piece() {
    // Call `n` is at the line `10 * n`. The tail loses its first calls while the run grows.
    let source = |revision: u64, calls: Range<usize>| {
        let first = 10 * calls.start as u64;
        document(revision, vec![run(first, calls, 1_000), block_of(5_000, "end", 10)])
    };
    let steps = [1..40, 1..41, 2..41, 5..45, 5..60, 30..70, 30..71, 69..71];
    let mut home = Home::new(source(1, steps[0].clone()));
    let mut mirror = home.connect(DEVICE);
    let mut older = mirror_after(&without_numbers(&home.full(8)));
    home.unsubscribe(8);
    for (revision, change) in (2..).zip(steps.windows(2)) {
        let (old, new) = (&change[0], &change[1]);
        let before = shown(&mirror);
        home.show(source(revision, new.clone()));
        let messages = home.step();
        apply(&mut mirror, messages.iter().cloned());
        apply(&mut older, without_numbers(&messages));

        let whole = numbered(&source(revision, new.clone()), mirror.last_revision());
        assert_eq!(*view(&mirror), whole);
        let published = shown(&mirror);
        assert_eq!(published.blocks[0].id.line(), 10 * new.start as u64);
        let calls: Vec<usize> = new.clone().collect();
        for device in [&mirror, &older] {
            assert_eq!(shown(device).blocks, published.blocks);
            assert_eq!(call_numbers(&shown(device)), calls, "each call one time");
            assert_eq!(device.oldest_loaded_line(), Some(10 * new.start as u64));
        }

        if old.start == new.start {
            let before = piece_of_each_call(&before);
            assert!(
                piece_of_each_call(&published).starts_with(&before),
                "a call went to another piece"
            );
        } else {
            let removed: Vec<u64> = messages
                .iter()
                .flat_map(|part| delta(part).removed_block_ids.clone())
                .collect();
            let sent: Vec<u64> = messages.iter().flat_map(upserts).map(|(line, _)| line).collect();
            for (_, line) in piece_of_each_call(&before) {
                assert!(
                    removed.contains(&line) || sent.contains(&line),
                    "the old piece {line} stays"
                );
            }
        }

        comes_back_after_each_part(&source(1, old.clone()), &source(2, new.clone()));
    }
}

/// A device that comes back before the change or after any of its parts gets the pieces that a new
/// device gets, and its first line is always the line of its first call.
fn comes_back_after_each_part(old: &ConversationDocument, new: &ConversationDocument) {
    let mut home = Home::new(old.clone());
    let start = home.full(DEVICE);
    home.show(new.clone());
    let parts = home.step();
    let pieces = shown(&home.connect(8)).blocks.clone();
    home.unsubscribe(8);
    for received in 0..parts.len() {
        let mut back = mirror_after(&start);
        apply(&mut back, parts[..received].iter().cloned());
        let first_call = call_numbers(&shown(&back))[0] as u64;
        assert_eq!(back.oldest_loaded_line(), Some(10 * first_call));
        home.unsubscribe(DEVICE);
        home.subscribe(DEVICE, cursor(&back));
        apply(&mut back, home.step());
        assert_eq!(shown(&back).blocks, pieces);
        assert_eq!(view(&back).blocks, new.blocks);
    }
}

#[test]
fn sync_a_tool_run_that_is_replaced_leaves_no_piece() {
    let end = || block_of(900, "end", 10);
    let steps = [
        vec![run(10, 0..40, 1_000), end()],
        // Shorter, then of one piece, then longer again.
        vec![run(10, 0..20, 1_000), end()],
        vec![run(10, 0..3, 1_000), end()],
        vec![run(10, 0..40, 1_000), end()],
        // Text comes between the calls: two runs, and the second one has pieces of its own.
        vec![
            run(10, 0..16, 1_000),
            block_of(25, "text", 100),
            run(26, 16..40, 1_000),
            end(),
        ],
        // The same calls in one run.
        vec![run(10, 0..40, 1_000), end()],
        vec![block_of(10, "text", 100), run(18, 8..40, 1_000), end()],
        vec![block_of(10, "text", 100), end()],
    ];
    let mut documents = (1..).zip(steps).map(|(revision, blocks)| document(revision, blocks));
    let mut home = Home::new(documents.next().expect("a document"));
    let mut mirror = home.connect(DEVICE);
    for document in documents {
        show(&mut home, &mut mirror, &document);
    }
    assert_eq!(lines(&shown(&mirror)), [10, 900]);
}

#[test]
fn sync_a_piece_that_goes_to_another_run_is_sent_again() {
    // The run loses its first piece. The other pieces have the same calls at the same lines, and
    // the second one is now the first one.
    let old = document(1, vec![run(10, 0..40, 1_000)]);
    let new = document(2, vec![block_of(10, "text", 10), run(18, 8..40, 1_000)]);
    let mut home = Home::new(old);
    let mut mirror = home.connect(DEVICE);
    let messages = show(&mut home, &mut mirror, &new);
    let sent: Vec<_> = messages.iter().flat_map(upserts).collect();
    assert_eq!(sent, [(10, 0), (18, 0), (26, 18), (34, 18), (42, 18)]);
}

#[test]
fn sync_each_message_of_a_long_document_keeps_its_limit_and_its_numbers() {
    // Pieces of one long call each, and many small calls.
    let mut blocks: Vec<Block> = (0..5)
        .map(|at| run(1 + 1_000 * at, 100 * index(at)..100 * index(at) + 100, 8_170))
        .collect();
    blocks.push(run(9_000, 500..700, 100));
    let source = document(1, blocks);
    let mut home = Home::new(source.clone());
    let messages = home.full(DEVICE);
    assert!(messages.len() > 5, "{} messages", messages.len());
    for message in &messages {
        assert!(message.encoded_len() <= MAX_CONVERSATION_MESSAGE_BYTES);
    }
    assert_eq!(view(&mirror_after(&messages)).blocks, source.blocks);
}

fn index(at: u64) -> usize {
    usize::try_from(at).expect("small")
}

/// One call of a random session.
#[derive(Clone)]
struct Step {
    line: u64,
    rows: u64,
    bytes: usize,
    /// Text is directly before this call, so a new run starts.
    after_text: bool,
    has_picture: bool,
}

/// The document of the calls from `first` on. Call `n` has the same line in each document.
fn session(revision: u64, steps: &[Step], first: usize) -> ConversationDocument {
    let mut blocks: Vec<Block> = Vec::new();
    let mut pictures: Option<u64> = None;
    for (n, step) in steps.iter().enumerate().skip(first) {
        if step.after_text && n > first {
            blocks.extend(pictures.take().map(picture));
            blocks.push(block_of(step.line - 1, "text", 50));
        }
        match blocks.last_mut().map(|block| &mut block.body) {
            Some(BlockBody::ToolRun(calls)) => calls.push(call(n, step.bytes)),
            _ => blocks.push(Block {
                id: BlockId::new(step.line),
                body: BlockBody::ToolRun(vec![call(n, step.bytes)]),
            }),
        }
        if step.has_picture && blocks.last().is_some_and(|run| run.id.line() < step.line) {
            pictures.get_or_insert(step.line);
        }
    }
    blocks.extend(pictures.map(picture));
    document(revision, blocks)
}

#[test]
fn sync_random_sessions_with_long_tool_runs_show_each_call_one_time() {
    let (mut divided, mut in_pieces, mut returns, mut later_starts) = (0, 0, 0, 0);
    for seed in 1..=150 {
        let mut rng = Rng(seed);
        let mut steps: Vec<Step> = Vec::new();
        let mut first = 0;
        let mut home: Option<(Home, Devices)> = None;
        for revision in 1..=8 {
            let most = if rng.gen_range(3) == 0 { 40 } else { 4 };
            for _ in 0..=rng.gen_range(most) {
                let after_text = rng.gen_range(12) == 0;
                let end = steps.last().map_or(1, |step| step.line + step.rows);
                steps.push(Step {
                    line: end + u64::from(after_text),
                    rows: 1 + rng.gen_range(3) as u64,
                    bytes: [20, 400, 1_500, 3_000, 9_000][rng.gen_range(5)],
                    after_text,
                    has_picture: rng.gen_range(15) == 0,
                });
            }
            // Results and pictures of earlier calls come, and text between two calls comes or goes.
            for _ in 0..rng.gen_range(3) {
                let at = steps.len() - 1 - rng.gen_range(steps.len().min(12));
                steps[at].bytes += [0, 10, 2_000][rng.gen_range(3)];
                steps[at].has_picture |= rng.gen_range(4) == 0;
                steps[at].after_text &= rng.gen_range(3) > 0;
            }
            // The start of the session leaves the tail.
            if rng.gen_range(3) == 0 {
                first += rng.gen_range(steps.len() - first).min(20);
            }
            first = first.max(steps.len().saturating_sub(200));
            let new = session(revision, &steps, first);
            let Some((home, devices)) = &mut home else {
                let mut started = Home::new(new);
                let full = started.full(DEVICE);
                let devices = Devices {
                    mirror: mirror_after(&full),
                    older: mirror_after(&without_numbers(&full)),
                };
                home = Some((started, devices));
                continue;
            };
            home.show(new.clone());
            let mut messages = home.step();
            divided += usize::from(messages.len() > 1);
            if messages.len() > 1 && rng.gen_range(2) == 0 {
                messages.truncate(rng.gen_range(messages.len()));
                devices.apply_whole_sessions(messages, &steps);
                home.unsubscribe(DEVICE);
                home.subscribe(DEVICE, cursor(&devices.mirror));
                messages = home.step();
                returns += 1;
            }
            devices.apply_whole_sessions(messages, &steps);
            let mirror = &devices.mirror;
            assert_eq!(*view(mirror), numbered(&new, mirror.last_revision()), "seed {seed}");
            let has_pieces = shown(mirror).blocks.len() > new.blocks.len();
            in_pieces += usize::from(has_pieces);
            later_starts += usize::from(has_pieces && first > 0);
        }
    }
    assert!(
        divided > 150 && in_pieces > 500 && returns > 50 && later_starts > 300,
        "{divided} changes in parts, {in_pieces} documents with pieces, {returns} returns, \
         {later_starts} documents with pieces and without the first call"
    );
}

/// Two devices that get the same messages. The older one does not know the number.
struct Devices {
    mirror: RemoteConversationState,
    older: RemoteConversationState,
}

impl Devices {
    /// After each message the view has a range of calls of the session: no call is missing or there
    /// two times, and no piece is a run of its own. The older device has the same calls.
    ///
    /// A device asks for the page above its first line. So the first block is never a later piece:
    /// its line is the line of its first call.
    fn apply_whole_sessions(&mut self, messages: Vec<EnvelopePayload>, steps: &[Step]) {
        for message in messages {
            assert!(message.encoded_len() <= MAX_CONVERSATION_MESSAGE_BYTES);
            apply(&mut self.older, without_numbers(std::slice::from_ref(&message)));
            apply(&mut self.mirror, [message]);
            let view = view(&self.mirror);
            let calls = call_numbers(&view);
            assert!(calls.windows(2).all(|pair| pair[0] + 1 == pair[1]), "{calls:?}");
            let is_run = |block: &Block| matches!(block.body, BlockBody::ToolRun(_));
            assert!(!view.blocks.windows(2).any(|pair| is_run(&pair[0]) && is_run(&pair[1])));

            let published = shown(&self.mirror);
            assert_eq!(shown(&self.older).blocks, published.blocks);
            if is_run(&published.blocks[0]) {
                let line = Some(steps[calls[0]].line);
                assert_eq!(self.mirror.oldest_loaded_line(), line);
                assert_eq!(self.older.oldest_loaded_line(), line);
            }
        }
    }
}
