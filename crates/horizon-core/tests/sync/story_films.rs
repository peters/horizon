use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_core::stories::{
    MediaPresence, StoryFeed, StoryFeedState, StoryFilmSource, StoryPrSnapshotMeta, StorySnapshot,
};
use horizon_core::sync::{SyncPublisher, SyncPublisherConfig};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_STORIES_V1, CAPABILITY_STORY_FILMS_V1, DeviceRole, EnvelopePayload, Hello, MAX_STORY_FILM_CHUNK_BYTES,
    PROTOCOL_VERSION, STORY_FILM_MIME_MP4, StoryFilmFace, StoryFilmReply, StoryFilmRequest, StoryFilmStatus,
    StoryListReply, StoryListRequest, StoryListStatus, StoryPiece, StoryPieceFilm, StoryPieceKind, StoryRow,
    StoryState, SyncEnvelope, Welcome, decode_and_sanitize_envelope, encode_envelope,
};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

type ClientWs = WebSocket<MaybeTlsStream<std::net::TcpStream>>;

fn mp4_box(kind: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(8 + payload.len()).expect("size");
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(payload);
    out
}

fn synthetic_mp4(mdat_len: usize) -> Vec<u8> {
    let mut mvhd = vec![0u8; 96];
    mvhd[12..16].copy_from_slice(&1_000u32.to_be_bytes());
    mvhd[16..20].copy_from_slice(&4_000u32.to_be_bytes());
    let mut tkhd = vec![0u8; 84];
    tkhd[40..44].copy_from_slice(&0x0001_0000_i32.to_be_bytes());
    tkhd[56..60].copy_from_slice(&0x0001_0000_i32.to_be_bytes());
    tkhd[76..80].copy_from_slice(&(1280u32 << 16).to_be_bytes());
    tkhd[80..84].copy_from_slice(&(720u32 << 16).to_be_bytes());
    [
        mp4_box(*b"ftyp", b"isom\x00\x00\x02\x00"),
        mp4_box(
            *b"moov",
            &[mp4_box(*b"mvhd", &mvhd), mp4_box(*b"trak", &mp4_box(*b"tkhd", &tkhd))].concat(),
        ),
        mp4_box(*b"mdat", &vec![0x3C; mdat_len]),
    ]
    .concat()
}

fn issue_tok(hub: &horizon_hub::HubHandle, id: &str, name: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, name, role, node, unix_now_ms())
            .expect("issue")
            .bearer_token
            .to_string()
    })
}

fn connect_away(url: &str, token: &str, dev_id: &str) -> (ClientWs, Welcome) {
    let mut req = url.into_client_request().expect("req");
    req.headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().expect("auth"));
    let (mut ws, _) = tungstenite::connect(req).expect("connect");
    if let MaybeTlsStream::Plain(tcp) = ws.get_ref() {
        tcp.set_read_timeout(Some(Duration::from_secs(5))).expect("rto");
        tcp.set_write_timeout(Some(Duration::from_secs(5))).expect("wto");
    }
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: dev_id.to_owned(),
        display_name: dev_id.to_owned(),
        role: DeviceRole::Full as i32,
        capabilities: vec![CAPABILITY_STORIES_V1.to_owned(), CAPABILITY_STORY_FILMS_V1.to_owned()],
        ..Hello::default()
    };
    let bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::Hello(hello)),
    })
    .expect("encode hello");
    ws.send(Message::Binary(bytes.into())).expect("send hello");
    let welcome = loop {
        let Message::Binary(data) = ws.read().expect("read welcome") else {
            continue;
        };
        let env = decode_and_sanitize_envelope(&data).expect("decode welcome");
        if let Some(EnvelopePayload::Welcome(w)) = env.payload {
            break w;
        }
    };
    (ws, welcome)
}

fn ask_list(ws: &mut ClientWs, node_id: &str, request_id: u64) -> StoryListReply {
    let bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::StoryListRequest(StoryListRequest {
            node_id: node_id.to_owned(),
            request_id,
            known_revision: 0,
        })),
    })
    .expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for StoryListReply");
        let Message::Binary(data) = ws.read().expect("read") else {
            continue;
        };
        let env = decode_and_sanitize_envelope(&data).expect("decode");
        if let Some(EnvelopePayload::StoryListReply(reply)) = env.payload
            && reply.request_id == request_id
        {
            return reply;
        }
    }
}

fn ask_film_settled(
    ws: &mut ClientWs,
    node_id: &str,
    request_id: &mut u64,
    film_key: &str,
    offset: u64,
    known_sha256: &[u8],
) -> StoryFilmReply {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        *request_id += 1;
        let id = *request_id;
        let bytes = encode_envelope(&SyncEnvelope {
            payload: Some(EnvelopePayload::StoryFilmRequest(StoryFilmRequest {
                node_id: node_id.to_owned(),
                request_id: id,
                film_key: film_key.to_owned(),
                face: StoryFilmFace::Unspecified as i32,
                offset,
                known_sha256: known_sha256.to_vec(),
            })),
        })
        .expect("encode");
        ws.send(Message::Binary(bytes.into())).expect("send");
        let reply = loop {
            assert!(Instant::now() < deadline, "timed out waiting for StoryFilmReply");
            let Message::Binary(data) = ws.read().expect("read") else {
                continue;
            };
            let env = decode_and_sanitize_envelope(&data).expect("decode");
            if let Some(EnvelopePayload::StoryFilmReply(r)) = env.payload
                && r.request_id == id
            {
                break r;
            }
        };
        if reply.status() != StoryFilmStatus::Loading {
            return reply;
        }
        std::thread::yield_now();
    }
}

fn wait_online(publisher: &SyncPublisher) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !publisher.is_online() {
        assert!(Instant::now() < deadline, "publisher did not come online");
        std::thread::yield_now();
    }
}

fn build_film_snapshot(revision: u64, key: &str, session_dir: PathBuf, with_pr_meta: bool) -> Arc<StorySnapshot> {
    let mut film_sources = HashMap::new();
    film_sources.insert(
        key.to_owned(),
        StoryFilmSource::ShowFile {
            session_folder: session_dir,
            path: PathBuf::from("demo.mp4"),
        },
    );
    let mut story_prs = HashMap::new();
    if with_pr_meta {
        story_prs.insert(
            ("example/board".to_owned(), 7),
            StoryPrSnapshotMeta {
                updated_ms: 2_000,
                has_picture: MediaPresence::Yes,
                has_film: MediaPresence::Yes,
            },
        );
    }
    Arc::new(StorySnapshot {
        revision,
        rows: vec![StoryRow {
            id: "story-1".into(),
            title: "Ship films".into(),
            state: StoryState::Working as i32,
            pieces: vec![StoryPiece {
                id: "piece-1".into(),
                title: "Demo clip".into(),
                kind: StoryPieceKind::Film as i32,
                finished_ms: 1_700_000_000_000,
                film: Some(StoryPieceFilm {
                    key: key.to_owned(),
                    has_closed: false,
                    has_open: false,
                }),
                ..StoryPiece::default()
            }],
            ..StoryRow::default()
        }],
        loose: Vec::new(),
        film_sources,
        film_fallbacks: HashMap::new(),
        story_prs,
    })
}

struct RestartCtx<'a> {
    url: &'a str,
    home_tok: &'a str,
    node_id: &'a str,
    home_root: PathBuf,
    session_dir: PathBuf,
    old_key: &'a str,
    expected_sha: &'a [u8; 32],
}

fn verify_restart_rotates_film_key(ctx: RestartCtx<'_>, away: &mut ClientWs, req_id: &mut u64) {
    let new_key = "fedcba9876543210fedcba9876543210";
    let snap2 = build_film_snapshot(20, new_key, ctx.session_dir, false);
    let mut cfg2 = SyncPublisherConfig::new(ctx.url, ctx.home_tok, "dev-home", ctx.node_id, "Synthetic Home");
    cfg2.poll_interval = Duration::from_millis(15);
    cfg2.horizon_root = Some(ctx.home_root);
    cfg2.story_feed = Some(StoryFeed::with_state(StoryFeedState::Ready(snap2)));
    let mut publisher2 = SyncPublisher::start(cfg2).expect("start publisher 2");
    wait_online(&publisher2);

    let stale = ask_film_settled(away, ctx.node_id, req_id, ctx.old_key, 0, &[]);
    assert_eq!(stale.status(), StoryFilmStatus::NotFound);

    let list2 = ask_list(away, ctx.node_id, 2);
    assert_eq!(list2.rows[0].pieces[0].film.as_ref().expect("new key").key, new_key);
    let fresh = ask_film_settled(away, ctx.node_id, req_id, new_key, 0, &[]);
    assert_eq!(fresh.status(), StoryFilmStatus::Ok);
    assert_eq!(fresh.sha256, ctx.expected_sha);

    assert!(publisher2.shutdown(Duration::from_secs(2)));
}

#[test]
fn sync_story_films_end_to_end_multi_chunk_restart_key_and_hash_check() {
    let tmp = TempDir::new().expect("tempdir");
    let hub = start_hub(&HubConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        tmp.path().join("hub.sqlite"),
    ))
    .expect("hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let node_id = "home-films";
    let home_tok = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, node_id);
    let away_tok = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");

    let session_dir = tmp.path().join("session");
    fs::create_dir_all(&session_dir).expect("mkdir");
    let mp4 = synthetic_mp4(300 * 1024);
    let expected_sha: [u8; 32] = Sha256::digest(&mp4).into();
    fs::write(session_dir.join("demo.mp4"), &mp4).expect("write demo");

    let key_run1 = "0123456789abcdef0123456789abcdef";
    let snap1 = build_film_snapshot(10, key_run1, session_dir.clone(), true);
    let mut cfg = SyncPublisherConfig::new(&url, &home_tok, "dev-home", node_id, "Synthetic Home");
    cfg.poll_interval = Duration::from_millis(15);
    cfg.horizon_root = Some(tmp.path().join("home-root"));
    cfg.story_feed = Some(StoryFeed::with_state(StoryFeedState::Ready(snap1)));
    let mut publisher1 = SyncPublisher::start(cfg).expect("start publisher 1");
    wait_online(&publisher1);

    let (mut away, welcome) = connect_away(&url, &away_tok, "dev-away");
    assert!(welcome.capabilities.iter().any(|c| c == CAPABILITY_STORIES_V1));
    assert!(welcome.capabilities.iter().any(|c| c == CAPABILITY_STORY_FILMS_V1));

    // Step 1: StoryListReply carries StoryPiece.film with random key and zero film files cached yet.
    let list = ask_list(&mut away, node_id, 1);
    assert_eq!(list.status(), StoryListStatus::Ok);
    let film_meta = list.rows[0].pieces[0].film.as_ref().expect("film present");
    assert_eq!(film_meta.key, key_run1);
    assert!(!film_meta.has_closed);
    assert!(!film_meta.has_open);
    assert!(
        !tmp.path().join("home-root/story-films").exists(),
        "story list must never download films"
    );

    // Step 2: Fetch multi-chunk MP4 in 256 KiB chunks and verify SHA-256 of complete bytes.
    let mut req_id = 10u64;
    let c0 = ask_film_settled(&mut away, node_id, &mut req_id, key_run1, 0, &[]);
    assert_eq!(c0.status(), StoryFilmStatus::Ok);
    assert_eq!(c0.mime, STORY_FILM_MIME_MP4);
    assert_eq!((c0.width, c0.height, c0.duration_ms), (1280, 720, 4_000));
    assert_eq!(c0.data.len(), MAX_STORY_FILM_CHUNK_BYTES);
    assert_eq!(c0.sha256, expected_sha);

    let c1 = ask_film_settled(
        &mut away,
        node_id,
        &mut req_id,
        key_run1,
        c0.data.len() as u64,
        &expected_sha,
    );
    assert_eq!(c1.status(), StoryFilmStatus::Ok);
    assert_eq!(c1.offset, MAX_STORY_FILM_CHUNK_BYTES as u64);
    let mut full = c0.data;
    full.extend_from_slice(&c1.data);
    assert_eq!(full.len() as u64, c0.total_bytes);
    assert_eq!(full, mp4);

    // Mismatched known_sha256 -> CHANGED; wrong offset -> NOT_FOUND.
    let changed = ask_film_settled(&mut away, node_id, &mut req_id, key_run1, 0, &[0xFF; 32]);
    assert_eq!(changed.status(), StoryFilmStatus::Changed);
    let bad_off = ask_film_settled(
        &mut away,
        node_id,
        &mut req_id,
        key_run1,
        c0.total_bytes + 1,
        &expected_sha,
    );
    assert_eq!(bad_off.status(), StoryFilmStatus::NotFound);

    // Step 3: Restart home with a fresh random key -> old key returns NOT_FOUND, new key works.
    assert!(publisher1.shutdown(Duration::from_secs(2)));
    verify_restart_rotates_film_key(
        RestartCtx {
            url: &url,
            home_tok: &home_tok,
            node_id,
            home_root: tmp.path().join("home-root"),
            session_dir,
            old_key: key_run1,
            expected_sha: &expected_sha,
        },
        &mut away,
        &mut req_id,
    );
    let _ = away.close(None);
    hub.stop();
}
