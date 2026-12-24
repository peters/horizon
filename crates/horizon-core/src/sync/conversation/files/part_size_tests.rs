use std::time::Duration;

use horizon_sync_protocol::{ConversationDelta, ConversationFileChunk, ConversationPictureChunk, EnvelopePayload};

use super::{
    FIRST_PART_BYTES, LARGE_MESSAGE_BYTES, MAX_CONVERSATION_FILE_CHUNK_BYTES, MAX_CONVERSATION_FILE_CHUNKS, PartSize,
    is_late, large_message_subscribers,
};

const KIB: usize = 1024;
const MIB: u64 = 1024 * 1024;

/// A link with a fixed delay both ways and a fixed rate.
struct Link {
    delay: Duration,
    bytes_per_second: u32,
}

impl Link {
    fn time(&self, bytes: usize) -> Duration {
        let bytes = u32::try_from(bytes).expect("part size");
        self.delay + Duration::from_secs(1) * bytes / self.bytes_per_second
    }
}

const SLOW: Link = Link {
    delay: Duration::from_millis(400),
    bytes_per_second: 25_000,
};
const FAST: Link = Link {
    delay: Duration::from_millis(300),
    bytes_per_second: 12_500_000,
};

/// Send a whole file. `extra` adds a delay to one part. Returns the size of each part.
fn send_file(size: u64, link: &Link, extra: impl Fn(usize) -> Duration) -> Vec<usize> {
    let mut rule = PartSize::new(MAX_CONVERSATION_FILE_CHUNK_BYTES, size);
    let mut remaining = size;
    let mut parts = Vec::new();
    while remaining > 0 {
        let seq = u32::try_from(parts.len()).expect("part count");
        let len = rule.next_len(remaining, seq);
        assert!(len > 0 && len <= MAX_CONVERSATION_FILE_CHUNK_BYTES);
        remaining -= len as u64;
        rule.record(link.time(len) + extra(parts.len()));
        parts.push(len);
    }
    parts
}

fn no_extra(_: usize) -> Duration {
    Duration::ZERO
}

fn good(rule: &mut PartSize, count: u32) {
    for _ in 0..count {
        rule.record(Duration::from_millis(100));
    }
}

fn slow(rule: &mut PartSize) {
    rule.record(Duration::from_secs(3));
}

#[test]
fn sync_file_part_size_stays_small_on_a_steady_slow_link() {
    let parts = send_file(10 * MIB, &SLOW, no_extra);
    let larger: Vec<_> = parts.iter().filter(|len| **len > FIRST_PART_BYTES).collect();
    assert!(larger.iter().all(|len| **len == 2 * FIRST_PART_BYTES), "{larger:?}");
    // The start, the tries after 8, 16 and 32 good parts, and then one try for each 64 good parts.
    assert!(larger.len() <= 13, "{} of {} parts", larger.len(), parts.len());
}

#[test]
fn sync_file_part_size_is_larger_for_a_small_file() {
    let first_and_smallest = |size: u64| {
        let parts = send_file(size, &SLOW, no_extra);
        (parts[0], *parts[..parts.len() - 1].iter().min().expect("parts"))
    };
    assert_eq!(first_and_smallest(MIB), (64 * KIB, 64 * KIB));
    assert_eq!(first_and_smallest(2 * MIB), (64 * KIB, 64 * KIB));
    assert_eq!(first_and_smallest(2 * MIB + 1), (32 * KIB, 32 * KIB));
}

#[test]
fn sync_file_part_size_reaches_the_largest_size_on_a_fast_link_with_a_long_delay() {
    let parts = send_file(10 * MIB, &FAST, no_extra);
    assert_eq!(
        parts[..4],
        [32 * KIB, 64 * KIB, 128 * KIB, MAX_CONVERSATION_FILE_CHUNK_BYTES]
    );
    let after_start = &parts[3..parts.len() - 1];
    assert!(after_start.iter().all(|len| *len == MAX_CONVERSATION_FILE_CHUNK_BYTES));
}

#[test]
fn sync_file_part_size_comes_back_after_one_slow_part() {
    let slow_part = 20;
    let parts = send_file(10 * MIB, &FAST, |part| {
        if part == slow_part {
            Duration::from_secs(2)
        } else {
            Duration::ZERO
        }
    });
    assert_eq!(parts[slow_part], 256 * KIB);
    assert!(parts[slow_part + 1..=slow_part + 8].iter().all(|len| *len == 128 * KIB));
    assert!(
        parts[slow_part + 9..parts.len() - 1]
            .iter()
            .all(|len| *len == 256 * KIB)
    );
}

#[test]
fn sync_file_part_size_never_needs_more_parts_than_the_protocol_allows() {
    let always_slow = |part: usize| {
        if part == 0 {
            Duration::ZERO
        } else {
            Duration::from_secs(5)
        }
    };
    let max_parts = usize::try_from(MAX_CONVERSATION_FILE_CHUNKS).expect("part limit");
    for size in [40 * MIB, 40 * MIB + 1, 256 * MIB - 1, 256 * MIB] {
        let parts = send_file(size, &SLOW, always_slow);
        assert!(parts.len() <= max_parts, "{size} bytes need {} parts", parts.len());
        assert_eq!(parts.iter().map(|len| *len as u64).sum::<u64>(), size);
    }
}

#[test]
fn sync_file_part_size_grows_when_a_file_would_reach_its_time_limit() {
    // Small parts need about 79 s for each MiB of this link, and the largest parts about 56 s.
    let link = Link {
        delay: Duration::from_millis(800),
        bytes_per_second: 19_800,
    };
    let limit = Duration::from_mins(30);
    let send = |size: u64| {
        let mut rule = PartSize::new(MAX_CONVERSATION_FILE_CHUNK_BYTES, size);
        let (mut sent, mut seq, mut used, mut late_parts) = (0, 0, Duration::ZERO, 0);
        while sent < size {
            let remaining = size - sent;
            let len = if is_late(sent, remaining, used, limit) {
                late_parts += 1;
                rule.largest_len(remaining)
            } else {
                rule.next_len(remaining, seq)
            };
            let time = link.time(len);
            rule.record(time);
            used += time;
            sent += len as u64;
            seq += 1;
        }
        (used, late_parts)
    };

    let (used, late_parts) = send(10 * MIB);
    assert!(used < limit, "{used:?}");
    assert_eq!(late_parts, 0);
    for size in [20 * MIB, 24 * MIB, 28 * MIB] {
        let (used, late_parts) = send(size);
        assert!(used + Duration::from_mins(2) < limit, "{size} bytes: {used:?}");
        assert!(late_parts > 0);
    }
}

#[test]
fn sync_file_part_size_waits_longer_after_each_failed_try() {
    let mut rule = PartSize::new(MAX_CONVERSATION_FILE_CHUNK_BYTES, 10 * MIB);
    good(&mut rule, 1);
    slow(&mut rule);
    assert_eq!(rule.size, 32 * KIB);
    for wait in [8, 16, 32, 64, 64] {
        good(&mut rule, wait - 1);
        assert_eq!(rule.size, 32 * KIB, "too early with a wait of {wait}");
        good(&mut rule, 1);
        assert_eq!(rule.size, 64 * KIB, "no try after {wait} good parts");
        slow(&mut rule);
        assert_eq!(rule.size, 32 * KIB);
    }

    // The try holds for 8 parts, so the wait starts again at 8, and the next failed try makes it 16.
    good(&mut rule, 64 + 8);
    assert_eq!(rule.size, 128 * KIB);
    slow(&mut rule);
    assert_eq!(rule.size, 64 * KIB);
    good(&mut rule, 15);
    assert_eq!(rule.size, 64 * KIB);
    good(&mut rule, 1);
    assert_eq!(rule.size, 128 * KIB);
}

#[test]
fn sync_file_part_size_does_not_use_the_time_of_a_disturbed_part() {
    let mut rule = PartSize::new(MAX_CONVERSATION_FILE_CHUNK_BYTES, 10 * MIB);
    good(&mut rule, 2);
    assert_eq!(rule.size, 128 * KIB);

    rule.note_large_message();
    slow(&mut rule);
    good(&mut rule, 1);
    assert_eq!(rule.size, 128 * KIB);

    good(&mut rule, 1);
    assert_eq!(rule.size, 256 * KIB);
}

#[test]
fn sync_file_part_size_counts_only_large_conversation_messages_with_a_subscriber() {
    let subscribers = |sent: &[EnvelopePayload]| -> Vec<u64> { large_message_subscribers(sent).collect() };
    let picture = |subscriber_id: u64, bytes: usize| {
        EnvelopePayload::ConversationPictureChunk(ConversationPictureChunk {
            subscriber_id,
            data: vec![0; bytes],
            ..Default::default()
        })
    };
    assert_eq!(subscribers(&[picture(7, LARGE_MESSAGE_BYTES)]), [7]);
    // Several small messages of one step count together, but only those to the same subscriber.
    let half = LARGE_MESSAGE_BYTES / 2;
    assert!(subscribers(&[picture(7, half)]).is_empty());
    assert_eq!(
        subscribers(&[picture(7, half), picture(8, half), picture(7, half)]),
        [7]
    );

    let delta = EnvelopePayload::ConversationDelta(ConversationDelta {
        subscriber_id: 7,
        queued_previews: vec!["x".repeat(LARGE_MESSAGE_BYTES)],
        ..Default::default()
    });
    assert_eq!(subscribers(&[delta]), [7]);

    let other_file = EnvelopePayload::ConversationFileChunk(ConversationFileChunk {
        subscriber_id: 7,
        data: vec![0; LARGE_MESSAGE_BYTES],
        ..Default::default()
    });
    assert!(subscribers(&[other_file]).is_empty());
}
