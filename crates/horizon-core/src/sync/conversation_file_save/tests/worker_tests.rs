use std::collections::VecDeque;
use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_CONVERSATION_V1, DeviceRole,
    EnvelopePayload, PROTOCOL_VERSION, SyncEnvelope, Welcome, encode_envelope,
};
use tempfile::tempdir;
use tungstenite::Message;

use super::super::worker::{
    ConversationFileSaveError, ConversationFileSaveEvent, ConversationFileSaveHandle, ConversationFileSaveWake,
    FileFetchSource, SAVE_PROGRESS_WAKE_MIN_INTERVAL, spawn_save_worker, start_conversation_file_save,
};
use super::super::write::is_part_file_name;
use crate::sync::{
    CONVERSATION_FILE_CLIENT_QUEUE_CAPACITY, ConversationFileEvent, ConversationFileFetchError,
    ConversationFileFetchRequest, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
};

struct FakeFetchSource {
    request_id: u64,
    events: Mutex<VecDeque<ConversationFileEvent>>,
    condvar: Condvar,
    /// The worker took each event and asked for the next one, so its work on the events is done.
    /// It changes only while `events` is locked.
    idle: AtomicBool,
    cancelled: AtomicBool,
}

impl FakeFetchSource {
    fn new(request_id: u64) -> Arc<Self> {
        Arc::new(Self {
            request_id,
            events: Mutex::new(VecDeque::new()),
            condvar: Condvar::new(),
            idle: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        })
    }

    fn push(&self, event: ConversationFileEvent) {
        let mut events = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        events.push_back(event);
        self.idle.store(false, Ordering::Release);
        drop(events);
        self.condvar.notify_all();
    }

    fn is_idle(&self) -> bool {
        self.idle.load(Ordering::Acquire)
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

struct FakeFetchHandle(Arc<FakeFetchSource>);

impl FileFetchSource for FakeFetchHandle {
    fn request_id(&self) -> u64 {
        self.0.request_id
    }

    fn recv_timeout(&self, timeout: Duration) -> Option<ConversationFileEvent> {
        let mut q = self.0.events.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ev) = q.pop_front() {
            return Some(ev);
        }
        self.0.idle.store(true, Ordering::Release);
        let (mut q, _) = self
            .0
            .condvar
            .wait_timeout(q, timeout)
            .unwrap_or_else(PoisonError::into_inner);
        q.pop_front()
    }

    fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        self.0.condvar.notify_all();
    }
}

fn wait_for_event(handle: &ConversationFileSaveHandle, timeout: Duration) -> ConversationFileSaveEvent {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(ev) = handle.try_recv() {
            return ev;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for save event");
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for condition");
}

fn list_part_files(dir: &Path) -> Vec<String> {
    if !dir.exists() {
        return Vec::new();
    }
    fs::read_dir(dir)
        .expect("read_dir")
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| is_part_file_name(name))
        .collect()
}

#[test]
fn conversation_file_save_worker_saves_empty_file() {
    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Horizon");
    let src = FakeFetchSource::new(11);
    src.push(ConversationFileEvent::Started { total_size: 0 });
    src.push(ConversationFileEvent::Finished);

    let handle = spawn_save_worker(
        FakeFetchHandle(Arc::clone(&src)),
        target.clone(),
        "empty.txt",
        None,
        Box::new(Instant::now),
        Box::new(SystemTime::now),
    )
    .expect("spawn");
    assert_eq!(handle.request_id(), 11);

    assert_eq!(
        wait_for_event(&handle, Duration::from_secs(2)),
        ConversationFileSaveEvent::Started { total_size: 0 }
    );
    let saved = wait_for_event(&handle, Duration::from_secs(2));
    assert_eq!(
        saved,
        ConversationFileSaveEvent::Saved {
            path: target.join("empty.txt"),
            total_size: 0,
        }
    );
    assert_eq!(handle.progress(), (0, 0));
    assert_eq!(fs::read(target.join("empty.txt")).expect("read"), b"");
    assert_eq!(
        fs::metadata(target.join("empty.txt")).expect("meta").mode() & 0o777,
        0o600
    );
    assert!(list_part_files(&target).is_empty());
}

#[test]
fn conversation_file_save_worker_saves_three_chunk_file_and_reports_progress() {
    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Horizon");
    let src = FakeFetchSource::new(22);

    let handle = spawn_save_worker(
        FakeFetchHandle(Arc::clone(&src)),
        target.clone(),
        "docs/tide-pool-notes.txt",
        None,
        Box::new(Instant::now),
        Box::new(SystemTime::now),
    )
    .expect("spawn");

    src.push(ConversationFileEvent::Started { total_size: 15 });
    assert_eq!(
        wait_for_event(&handle, Duration::from_secs(2)),
        ConversationFileSaveEvent::Started { total_size: 15 }
    );

    src.push(ConversationFileEvent::Chunk(b"chunk".to_vec()));
    wait_until(Duration::from_secs(2), || handle.progress() == (5, 15));

    src.push(ConversationFileEvent::Chunk(b"-two-".to_vec()));
    wait_until(Duration::from_secs(2), || handle.progress() == (10, 15));

    src.push(ConversationFileEvent::Chunk(b"three".to_vec()));
    src.push(ConversationFileEvent::Finished);

    let saved = wait_for_event(&handle, Duration::from_secs(2));
    assert_eq!(
        saved,
        ConversationFileSaveEvent::Saved {
            path: target.join("tide-pool-notes.txt"),
            total_size: 15,
        }
    );
    assert_eq!(handle.progress(), (15, 15));
    assert_eq!(
        fs::read(target.join("tide-pool-notes.txt")).expect("read"),
        b"chunk-two-three"
    );
    assert!(list_part_files(&target).is_empty());
}

#[test]
fn conversation_file_save_worker_propagates_mid_transfer_engine_error_and_cleans_part() {
    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Horizon");
    let src = FakeFetchSource::new(33);
    src.push(ConversationFileEvent::Started { total_size: 20 });
    src.push(ConversationFileEvent::Chunk(b"halfway".to_vec()));
    src.push(ConversationFileEvent::Failed(ConversationFileFetchError::Disconnected));

    let handle = spawn_save_worker(
        FakeFetchHandle(Arc::clone(&src)),
        target.clone(),
        "interrupted.bin",
        None,
        Box::new(Instant::now),
        Box::new(SystemTime::now),
    )
    .expect("spawn");

    assert_eq!(
        wait_for_event(&handle, Duration::from_secs(2)),
        ConversationFileSaveEvent::Started { total_size: 20 }
    );
    assert_eq!(
        wait_for_event(&handle, Duration::from_secs(2)),
        ConversationFileSaveEvent::Failed(ConversationFileSaveError::Fetch(
            ConversationFileFetchError::Disconnected
        ))
    );
    assert!(!target.join("interrupted.bin").exists());
    assert!(list_part_files(&target).is_empty());
}

#[test]
fn conversation_file_save_worker_fails_on_short_count_at_finished_and_cleans_part() {
    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Horizon");
    let src = FakeFetchSource::new(44);
    src.push(ConversationFileEvent::Started { total_size: 50 });
    src.push(ConversationFileEvent::Chunk(b"only10byte".to_vec()));
    src.push(ConversationFileEvent::Finished);

    let handle = spawn_save_worker(
        FakeFetchHandle(Arc::clone(&src)),
        target.clone(),
        "short.bin",
        None,
        Box::new(Instant::now),
        Box::new(SystemTime::now),
    )
    .expect("spawn");

    assert_eq!(
        wait_for_event(&handle, Duration::from_secs(2)),
        ConversationFileSaveEvent::Started { total_size: 50 }
    );
    assert_eq!(
        wait_for_event(&handle, Duration::from_secs(2)),
        ConversationFileSaveEvent::Failed(ConversationFileSaveError::SizeMismatch)
    );
    assert!(!target.join("short.bin").exists());
    assert!(list_part_files(&target).is_empty());
}

#[test]
fn conversation_file_save_worker_cancel_and_drop_remove_part_and_cancel_fetch() {
    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Horizon");

    // Explicit cancel().
    let src1 = FakeFetchSource::new(55);
    let handle1 = spawn_save_worker(
        FakeFetchHandle(Arc::clone(&src1)),
        target.clone(),
        "cancelled.bin",
        None,
        Box::new(Instant::now),
        Box::new(SystemTime::now),
    )
    .expect("spawn 1");
    src1.push(ConversationFileEvent::Started { total_size: 100 });
    src1.push(ConversationFileEvent::Chunk(b"part1".to_vec()));
    wait_until(Duration::from_secs(2), || handle1.progress() == (5, 100));
    assert_eq!(list_part_files(&target).len(), 1);

    handle1.cancel();
    assert!(src1.is_cancelled());
    let _ = wait_for_event(&handle1, Duration::from_secs(2)); // Started
    assert_eq!(
        wait_for_event(&handle1, Duration::from_secs(2)),
        ConversationFileSaveEvent::Failed(ConversationFileSaveError::Fetch(ConversationFileFetchError::Cancelled))
    );
    wait_until(Duration::from_secs(2), || list_part_files(&target).is_empty());
    assert!(!target.join("cancelled.bin").exists());

    // Drop cancels and removes part file.
    let src2 = FakeFetchSource::new(56);
    let handle2 = spawn_save_worker(
        FakeFetchHandle(Arc::clone(&src2)),
        target.clone(),
        "dropped.bin",
        None,
        Box::new(Instant::now),
        Box::new(SystemTime::now),
    )
    .expect("spawn 2");
    src2.push(ConversationFileEvent::Started { total_size: 100 });
    src2.push(ConversationFileEvent::Chunk(b"part2".to_vec()));
    wait_until(Duration::from_secs(2), || handle2.progress() == (5, 100));
    assert_eq!(list_part_files(&target).len(), 1);

    drop(handle2);
    assert!(src2.is_cancelled());
    wait_until(Duration::from_secs(2), || list_part_files(&target).is_empty());
    assert!(!target.join("dropped.bin").exists());
}

#[test]
fn conversation_file_save_worker_rate_limits_progress_wakes_and_always_wakes_on_last_event() {
    let tmp = tempdir().expect("tempdir");
    let target = tmp.path().join("Horizon");
    let src = FakeFetchSource::new(66);

    let mut wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    let wake: ConversationFileSaveWake = Arc::new(move || {
        wakes_cb.fetch_add(1, Ordering::AcqRel);
    });

    // Injected monotonic clock controlled by the test.
    let base = Instant::now();
    let clock = Arc::new(Mutex::new(base));
    let clock_for_worker = Arc::clone(&clock);
    let mono_clock = Box::new(move || *clock_for_worker.lock().unwrap_or_else(PoisonError::into_inner));

    let handle = spawn_save_worker(
        FakeFetchHandle(Arc::clone(&src)),
        target.clone(),
        "paced.bin",
        Some(wake),
        mono_clock,
        Box::new(SystemTime::now),
    )
    .expect("spawn");

    // An event and the progress are visible before the worker calls the wake. Thus each step waits
    // until the worker is idle before it reads the count or moves the clock.

    // Started at t0 -> wake #1.
    src.push(ConversationFileEvent::Started { total_size: 12 });
    wait_until(Duration::from_secs(10), || src.is_idle());
    assert_eq!(
        wait_for_event(&handle, Duration::from_secs(2)),
        ConversationFileSaveEvent::Started { total_size: 12 }
    );
    assert_eq!(wakes.load(Ordering::Acquire), 1);

    // Chunk 1 at t0 + 20 ms (< 100 ms) -> suppressed (still 1).
    *clock.lock().unwrap_or_else(PoisonError::into_inner) = base + Duration::from_millis(20);
    src.push(ConversationFileEvent::Chunk(b"aaaa".to_vec()));
    wait_until(Duration::from_secs(10), || src.is_idle());
    assert_eq!(handle.progress(), (4, 12));
    assert_eq!(wakes.load(Ordering::Acquire), 1);

    // Chunk 2 at t0 + 100 ms (>= 100 ms) -> wake #2.
    *clock.lock().unwrap_or_else(PoisonError::into_inner) = base + SAVE_PROGRESS_WAKE_MIN_INTERVAL;
    src.push(ConversationFileEvent::Chunk(b"bbbb".to_vec()));
    wait_until(Duration::from_secs(10), || src.is_idle());
    assert_eq!(handle.progress(), (8, 12));
    assert_eq!(wakes.load(Ordering::Acquire), 2);

    // Chunk 3 at t0 + 110 ms (< 100 ms since wake #2) -> suppressed, then Finished at t0 + 110 ms
    // MUST still wake unconditionally -> wake #3!
    *clock.lock().unwrap_or_else(PoisonError::into_inner) = base + Duration::from_millis(110);
    src.push(ConversationFileEvent::Chunk(b"cccc".to_vec()));
    src.push(ConversationFileEvent::Finished);
    assert!(matches!(
        wait_for_event(&handle, Duration::from_secs(2)),
        ConversationFileSaveEvent::Saved { total_size: 12, .. }
    ));
    // The worker drops the wake when it ends, so no later wake can come after this count.
    wait_until(Duration::from_secs(10), || Arc::get_mut(&mut wakes).is_some());
    assert_eq!(wakes.load(Ordering::Acquire), 3);
}

#[test]
fn conversation_file_save_tenth_request_returns_busy_before_starting_a_thread() {
    let tmp = tempdir().expect("tempdir");

    // Minimal loopback WebSocket server that completes Hello/Welcome with conversation-files-v1
    // and holds the first ConversationFileRequest open without replying, so 1 active + 8 queued
    // transfers stay live and the 10th request hits Busy before any 10th save thread starts.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let stop_server = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop_server);
    let server_thread = std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let Ok(mut ws) = tungstenite::accept(stream) else {
            return;
        };
        let _ = ws.read(); // Hello
        let welcome = SyncEnvelope {
            payload: Some(EnvelopePayload::Welcome(Welcome {
                protocol_version: PROTOCOL_VERSION,
                store_id: "store-1".into(),
                role: DeviceRole::Full as i32,
                capabilities: vec![
                    CAPABILITY_CONVERSATION_V1.into(),
                    CAPABILITY_CONVERSATION_EPOCH_V1.into(),
                    CAPABILITY_CONVERSATION_FILES_V1.into(),
                ],
                server_time_ms: 1,
                acked_input_seq: 0,
            })),
        };
        let _ = ws.send(Message::Binary(encode_envelope(&welcome).expect("encode").into()));
        let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(50)));
        while !stop_flag.load(Ordering::Acquire) {
            let _ = ws.read();
        }
    });

    let token = "tok_0123456789abcdef0123456789abcdef";
    let mut cfg = SyncSubscriberConfig::new(
        &format!("ws://{addr}/sync"),
        SyncSubscriberAuth::bearer(token),
        tmp.path().join("sub.sqlite"),
        "away-1",
        "Away",
        DeviceRole::Full,
    );
    cfg.enable_conversation_sync = true;
    let mut sub = SyncSubscriber::start(cfg).expect("start sub");

    wait_until(Duration::from_secs(5), || sub.supports_conversation_files("home-node"));

    let max_live = 1 + CONVERSATION_FILE_CLIENT_QUEUE_CAPACITY;
    assert_eq!(max_live, 9);

    let target = tmp.path().join("Horizon");
    let mut live_saves = Vec::new();
    for idx in 0..max_live {
        let req = ConversationFileFetchRequest {
            node_id: "home-node".into(),
            panel_id: "panel-1".into(),
            stream_epoch: 1,
            revision: 1,
            block_id: 1,
            embed_index: u32::try_from(idx).expect("u32"),
            max_bytes: 1024,
        };
        let fetch_handle = sub.request_conversation_file(req).expect("slot within 1+8 bound");
        let save_handle =
            start_conversation_file_save(fetch_handle, target.clone(), "note.txt", None).expect("start save");
        live_saves.push(save_handle);
    }

    // Tenth request is rejected by the engine with Busy before start_conversation_file_save
    // can ever be called or a 10th thread can start.
    let tenth_req = ConversationFileFetchRequest {
        node_id: "home-node".into(),
        panel_id: "panel-1".into(),
        stream_epoch: 1,
        revision: 1,
        block_id: 1,
        embed_index: 9,
        max_bytes: 1024,
    };
    assert_eq!(
        sub.request_conversation_file(tenth_req).err(),
        Some(ConversationFileFetchError::Busy)
    );

    drop(live_saves);
    stop_server.store(true, Ordering::Release);
    let _ = sub.shutdown(Duration::from_secs(2));
    let _ = server_thread.join();
}
