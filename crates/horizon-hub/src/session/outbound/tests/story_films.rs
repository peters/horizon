use horizon_sync_protocol::{
    EnvelopePayload, MAX_STORY_FILM_CHUNK_BYTES, STORY_FILM_MIME_MP4, STORY_FILM_SHA256_BYTES, StoryFilmReply,
    StoryFilmStatus,
};

use super::{BULK_LANES, BulkLane, NODE, fixture, screen};
use crate::conversation::picture_outbound::MAX_PICTURE_OUTBOUND_DATA_CHUNKS;

fn film_reply(request_id: u64, size: usize, fill: u8) -> StoryFilmReply {
    StoryFilmReply {
        node_id: NODE.into(),
        request_id,
        status: StoryFilmStatus::Ok as i32,
        total_bytes: size as u64,
        offset: 0,
        data: vec![fill; size],
        sha256: vec![fill; STORY_FILM_SHA256_BYTES],
        mime: STORY_FILM_MIME_MP4.into(),
        width: 1280,
        height: 720,
        duration_ms: 1_000,
    }
}

#[test]
fn story_film_waits_for_picture_headroom_and_preserves_terminal_order_and_delay() {
    let client = fixture();
    client.see("p-1");
    client.store_log("p-1", 1, 20, 40);
    client.live_screen(screen("p-1", 1, 2, 20));
    client.pong(1);

    // Queue a full 256 KiB film chunk alongside live terminal output and urgent control.
    client.slot(|slot| {
        slot.story_film
            .set_data_chunk(film_reply(77, MAX_STORY_FILM_CHUNK_BYTES, 0xAB));
    });

    // Step 1 delivers urgent control, live screen, and visible terminal log BEFORE the film chunk.
    let step1 = client.step();
    let film_pos = step1
        .iter()
        .position(|p| matches!(p, EnvelopePayload::StoryFilmReply(_)));
    let pong_pos = step1
        .iter()
        .position(|p| matches!(p, EnvelopePayload::Pong(p) if p.seq == 1));
    let screen_pos = step1
        .iter()
        .position(|p| matches!(p, EnvelopePayload::ScreenSnapshot(_)));
    let log_pos = step1.iter().position(|p| matches!(p, EnvelopePayload::LineLogBatch(_)));
    assert!(pong_pos.is_some(), "urgent pong must leave in step 1");
    assert!(screen_pos.is_some(), "live screen must leave in step 1");
    assert!(log_pos.is_some(), "terminal log must leave in step 1");
    if let Some(fp) = film_pos {
        assert!(pong_pos.expect("pong") < fp);
        assert!(screen_pos.expect("screen") < fp);
        assert!(log_pos.expect("log") < fp);
    }

    // After draining, the hub retains zero film bytes.
    let mut drained = step1;
    drained.extend(client.all_steps().into_iter().flatten());
    assert!(
        drained
            .iter()
            .any(|p| matches!(p, EnvelopePayload::StoryFilmReply(r) if r.request_id == 77)),
        "film chunk must drain once urgent terminal traffic is sent"
    );
    assert_eq!(client.slot(|slot| slot.story_film.queued_data_bytes()), 0);

    // When the picture queue is full (at MAX_PICTURE_OUTBOUND_DATA_CHUNKS), a film data chunk waits
    // until picture headroom opens, while terminal output still goes out first.
    for req_id in 1..=(MAX_PICTURE_OUTBOUND_DATA_CHUNKS as u64) {
        client.picture(req_id, 1024);
    }
    client.slot(|slot| {
        assert!(!slot.conversation.pictures.has_data_headroom());
        slot.story_film.set_data_chunk(film_reply(88, 4096, 0xEF));
        slot.bulk.next_lane = BULK_LANES
            .iter()
            .position(|lane| matches!(lane, BulkLane::StoryFilm))
            .expect("StoryFilm lane");
    });
    client.live_screen(screen("p-1", 1, 3, 20));
    let blocked_step = client.step();
    assert!(
        matches!(blocked_step.first(), Some(EnvelopePayload::ScreenSnapshot(s)) if s.screen_rev == 3),
        "live screen must lead the step"
    );
    assert!(
        !blocked_step
            .iter()
            .any(|p| matches!(p, EnvelopePayload::StoryFilmReply(r) if r.request_id == 88)),
        "film chunk must wait while picture queue is at its limit"
    );
    assert_eq!(client.slot(|slot| slot.story_film.queued_data_bytes()), 4096);

    let rest: Vec<_> = client.all_steps().into_iter().flatten().collect();
    assert!(
        rest.iter()
            .any(|p| matches!(p, EnvelopePayload::StoryFilmReply(r) if r.request_id == 88)),
        "film chunk must drain once picture queue drops below the limit"
    );
    assert_eq!(client.slot(|slot| slot.story_film.queued_data_bytes()), 0);
}
