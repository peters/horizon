use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;

use horizon_conversation::{PermissionPromptCode, PermissionPromptOption};

use super::*;

const TITLE: &str = "[ ! ] Action Required | Badge";
const BLINK: &str = "[ . ] Action Required | Badge";
const MENU: &[u8] = b"\x1b[2J\x1b[H$ paint low tide";

struct Home {
    source: TitleSource,
    terminal: Terminal,
    keys: Arc<Mutex<Vec<u8>>>,
}

impl Home {
    /// A menu that the home proved on its screen.
    fn new() -> Self {
        let (terminal, mirror) = Terminal::spawn_synced_mirror(10, 40, 100);
        let keys = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::clone(&keys);
        mirror.set_input_sink(Some(Arc::new(move |bytes: &[u8], _: crate::sync::MirrorInputKind| {
            sent.lock().expect("keys").extend_from_slice(bytes);
        })));
        terminal.set_program_title_for_test(TITLE);
        terminal.feed_static_bytes(MENU);
        let mut home = Self {
            source: TitleSource::default(),
            terminal,
            keys,
        };
        home.prove();
        home
    }

    fn prove(&mut self) {
        let PromptLook::Shown(screen) = self.terminal.prompt_look() else {
            panic!("no rows");
        };
        let proof = Proof {
            refusal: b'3',
            fingerprint: [7; 32],
            inputs: self.terminal.prompt_inputs().1,
            screen: digest(&screen).expect("the title waits"),
        };
        self.source.observe(self.terminal.prompt_generation(), Some(proof));
    }

    fn draw(&self, bytes: &[u8]) {
        self.terminal.feed_static_bytes(bytes);
    }

    /// A key of the person at the computer.
    fn type_key(&self) {
        let sent = self.terminal.sync_handle().output_wake.count_input(None, b"1", || true);
        assert!(sent.is_some());
    }

    fn look(&mut self, now: Instant) -> Option<bool> {
        self.source.look_wait = None;
        let generation = self.terminal.prompt_generation();
        self.source.look_at_open(&self.terminal, generation, now)
    }

    fn open(&self) -> TitlePermission {
        self.source.permission.clone().expect("open permission")
    }

    fn answer(&self, permission: &TitlePermission) -> bool {
        permission.answer_local(permission.id(), b'1', &self.terminal)
    }

    fn keys(&self) -> Vec<u8> {
        self.keys.lock().expect("keys").clone()
    }
}

#[test]
fn the_same_menu_drawn_again_keeps_its_id_and_takes_one_answer() {
    let mut home = Home::new();
    let first = home.open();
    for title in [BLINK, TITLE, BLINK] {
        home.terminal.set_program_title_for_test(title);
        home.draw(MENU);
        assert!(first.is_current(&home.terminal), "other output took the button away");
        assert_eq!(home.look(Instant::now()), Some(false));
        assert_eq!(home.open().id(), first.id());
    }
    assert!(!first.answer_local("screen:other", b'1', &home.terminal));
    assert!(home.answer(&first));
    assert!(!home.answer(&first), "a second answer");
    assert_eq!(home.keys(), b"1");
    home.draw(MENU);
    assert_eq!(home.look(Instant::now()), None, "an answered menu stayed open");
}

#[test]
fn output_during_a_look_keeps_an_equal_menu_and_asks_for_a_new_look() {
    let mut home = Home::new();
    let first = home.open();
    home.draw(MENU);
    let before = home.terminal.prompt_generation();
    // The next blink comes after the count was read and before the look ends.
    home.terminal.set_program_title_for_test(BLINK);
    let kept = home.source.look_at_open(&home.terminal, before, Instant::now());
    assert_eq!(kept, Some(false), "output closed an open menu");
    assert_eq!(home.open().id(), first.id());
    assert_eq!(home.source.look_wait, Some(LOOK_AGAIN));
    assert_eq!(home.look(Instant::now()), Some(false));
    assert_eq!(home.source.look_wait, None, "a settled look waits for output only");
}

#[test]
fn looks_that_miss_the_grid_keep_the_menu_for_a_limited_time() {
    let mut home = Home::new();
    let first = home.open();
    home.terminal.set_program_title_for_test(BLINK);
    let handle = home.terminal.sync_handle();
    let start = Instant::now();
    let at = |millis| start + Duration::from_millis(millis);

    let held = handle.lock_for_test();
    for millis in [0, 16, 32, 499] {
        assert_eq!(home.look(at(millis)), Some(false), "after {millis} ms");
        assert_eq!(home.source.look_wait, Some(LOOK_AGAIN));
        assert!(first.is_current(&home.terminal));
    }
    drop(held);
    // One look that settles starts the time again.
    assert_eq!(home.look(at(499)), Some(false));
    assert_eq!(home.open().id(), first.id());

    home.terminal.set_program_title_for_test(TITLE);
    let held = handle.lock_for_test();
    assert_eq!(home.look(at(600)), Some(false));
    assert_eq!(home.look(at(1_099)), Some(false));
    assert_eq!(
        home.look(at(1_100)),
        Some(true),
        "a menu that nobody can see stayed open"
    );
    drop(held);
    assert!(home.source.permission.is_none());
    assert!(!first.is_current(&home.terminal));
    assert!(!home.answer(&first));
    assert_eq!(home.keys(), b"");
}

#[test]
fn an_input_ends_the_request_at_once_also_when_nobody_can_read_the_screen() {
    let now = Instant::now();
    // Without other output.
    let mut home = Home::new();
    home.type_key();
    assert!(!home.open().is_current(&home.terminal));
    assert_eq!(home.look(now), Some(true));
    assert!(home.source.permission.is_none());

    // Another thread holds the grid.
    let mut home = Home::new();
    home.draw(MENU);
    home.type_key();
    let handle = home.terminal.sync_handle();
    let held = handle.lock_for_test();
    assert_eq!(home.look(now), Some(true));
    drop(held);
    assert_eq!(home.source.look_wait, None);

    // The input comes during the look, so the equal rows can be the next menu.
    let mut home = Home::new();
    home.draw(MENU);
    let generation = home.terminal.prompt_generation();
    let look = home.terminal.prompt_look();
    home.type_key();
    let inputs = home.terminal.prompt_inputs();
    assert_eq!(home.source.settle(&look, inputs, generation, now), Some(true));
    assert!(home.source.permission.is_none());

    // The alternate screen gives no rows.
    let mut home = Home::new();
    home.draw(b"\x1b[?1049h");
    home.type_key();
    assert_eq!(home.look(now), Some(true));
}

#[test]
fn after_an_input_a_new_request_waits_until_the_old_menu_can_be_gone() {
    let mut home = Home::new();
    let first = home.open();
    let now = Instant::now();
    home.type_key();
    assert_eq!(home.look(now), Some(true));
    assert_eq!(
        home.source.observed_generation,
        Some(home.terminal.prompt_generation()),
        "the answered menu needs new output"
    );
    assert!(home.source.waits_after_input(now));
    assert_eq!(home.source.look_wait, Some(AFTER_INPUT));
    assert!(home.source.waits_after_input(now + Duration::from_millis(399)));
    assert_eq!(home.source.look_wait, Some(Duration::from_millis(1)));
    assert!(!home.source.waits_after_input(now + Duration::from_millis(400)));

    home.draw(MENU);
    home.prove();
    assert_ne!(home.open().id(), first.id());
    assert!(!home.answer(&first), "the old answer reached the new request");
    let second = home.open();
    assert!(home.answer(&second));
    assert_eq!(home.keys(), b"1");
}

#[test]
fn another_screen_or_another_terminal_does_not_keep_the_permission() {
    let now = Instant::now();
    for other in [&b"\x1b[2J\x1b[H$ paint high tide"[..], b"\x1b[?1049h"] {
        let mut home = Home::new();
        let first = home.open();
        home.draw(other);
        assert!(!home.answer(&first), "the answer went to another screen");
        assert_eq!(home.look(now), None);
        assert_eq!(home.keys(), b"");
    }
    for title in ["[ ! ] Action Required | Lamp", "\u{2802} Working"] {
        let mut home = Home::new();
        let first = home.open();
        home.terminal.set_program_title_for_test(title);
        assert!(!home.answer(&first), "{title}");
        assert_eq!(home.look(now), None, "{title}");
    }

    let screen = |columns| PromptScreen {
        rows: vec!["$ paint low tide".into()],
        columns,
        title: TITLE.into(),
    };
    assert_ne!(digest(&screen(40)), digest(&screen(41)), "another size");

    let mut home = Home::new();
    let first = home.open();
    let other = Home::new();
    home.terminal = other.terminal;
    assert!(!home.answer(&first));
    assert_eq!(home.look(now), Some(true), "another terminal kept the permission");
    assert_eq!(other.keys.lock().expect("keys").as_slice(), b"");
}

#[test]
fn an_answer_to_the_first_id_of_a_menu_with_a_second_id_sends_no_key() {
    let mut home = Home::new();
    let first = home.open();
    // The program draws the same menu below another row, as at a new size.
    home.draw(b"\x1b[2J\x1b[Hearlier work\r\n$ paint low tide");
    assert_eq!(home.look(Instant::now()), None);
    home.prove();
    let second = home.open();
    assert_ne!(first.id(), second.id());

    let handle = home.terminal.sync_handle();
    for open in [&first, &second] {
        assert!(!open.answer_local(first.id(), b'1', &home.terminal));
        assert_eq!(open.answer_remote(first.id(), b'1', &handle), TitleAnswer::Stale);
    }
    assert_eq!(home.keys(), b"");
    assert!(home.answer(&second), "the old answer used up the request");
    assert_eq!(home.keys(), b"1");
}

#[test]
fn the_button_stays_when_output_wakes_the_publisher_before_the_next_look() {
    let mut home = Home::new();
    let permission = home.open();
    let handle = home.terminal.sync_handle();
    let wakes = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&wakes);
    let wake: crate::terminal::SyncWakeFn = Arc::new(move || {
        count.fetch_add(1, Ordering::Relaxed);
    });
    handle.output_wake.attach_sync_wake(&wake);
    home.terminal.set_program_title_for_test(BLINK);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    // The publisher reads the catalog on this wake. No other wake comes when the home looked again.
    handle.output_wake.clear_sync_dirty();
    assert!(permission.is_current(&home.terminal));
    assert_eq!(home.look(Instant::now()), Some(false));
    assert!(permission.is_current(&home.terminal));
}

#[test]
fn a_click_after_a_key_at_the_home_sends_no_second_key() {
    // The first case has the answered menu on the screen. The others have the next, equal menu.
    for wait in [None, Some(0), Some(10), Some(40), Some(80)] {
        let home = Home::new();
        let first = home.open();
        home.type_key();
        if let Some(wait) = wait {
            home.draw(MENU);
            std::thread::sleep(Duration::from_millis(wait));
        }
        assert!(!home.answer(&first), "{wait:?}");
        assert_eq!(home.keys(), b"", "{wait:?}");
    }
}

#[test]
fn an_input_between_the_look_and_the_key_stops_the_key() {
    let home = Home::new();
    let first = home.open();
    let handle = home.terminal.sync_handle();
    let result = first.answer(first.id(), &handle, Duration::ZERO, |inputs| {
        home.type_key();
        send_local(&home.terminal, inputs, b'1')
    });
    assert_eq!(result, TitleAnswer::Stale);
    assert_eq!(home.keys(), b"");
    assert!(!first.taken.load(Ordering::Acquire), "no answer went out");
    assert!(!home.answer(&first));
}

#[test]
fn an_input_while_the_answer_waits_for_the_grid_stops_the_key() {
    let home = Home::new();
    let first = home.open();
    let handle = home.terminal.sync_handle();
    while_another_reader_holds_the_grid(
        &home.terminal,
        |handle| {
            let sent = handle.output_wake.count_input(None, b"1", || true);
            assert!(sent.is_some());
        },
        || {
            let result = first.answer(first.id(), &handle, AWAY_LOOK_LIMIT, |inputs| {
                send_local(&home.terminal, inputs, b'1')
            });
            assert_eq!(result, TitleAnswer::Stale);
        },
    );
    assert_eq!(home.keys(), b"");
}

#[test]
fn a_first_click_during_a_blink_sends_its_key() {
    let home = Home::new();
    let first = home.open();
    home.terminal.set_program_title_for_test(BLINK);
    assert!(home.answer(&first), "a blink refused the first click");
    assert_eq!(home.keys(), b"1");
}

#[test]
fn a_click_at_the_home_never_waits_for_the_grid() {
    let home = Home::new();
    let first = home.open();
    let handle = home.terminal.sync_handle();
    let held = handle.lock_for_test();
    // The computer can stop this thread, so one quick answer is enough.
    let quick = (0..40).any(|_| {
        let started = Instant::now();
        assert!(!home.answer(&first), "the key went out without a look");
        started.elapsed() < AWAY_LOOK_LIMIT / 2
    });
    assert!(quick, "each click waited for the grid");
    drop(held);
    assert_eq!(home.keys(), b"");
    assert!(home.answer(&first), "a missed look used up the request");
    assert_eq!(home.keys(), b"1");
}

#[test]
fn an_away_answer_waits_a_short_time_for_the_grid() {
    let home = Home::new();
    let first = home.open();
    let handle = home.terminal.sync_handle();
    let held = handle.lock_for_test();
    let started = Instant::now();
    assert_eq!(first.answer_remote(first.id(), b'1', &handle), TitleAnswer::Stale);
    assert!(started.elapsed() >= AWAY_LOOK_LIMIT);
    drop(held);

    // This terminal has no process, so an answer that got its look says so. A slow computer can take longer than the
    // limit, so one of these answers is enough.
    let waited = (0..40).any(|_| {
        let home = Home::new();
        let first = home.open();
        let handle = home.terminal.sync_handle();
        let mut looked = false;
        let held = while_another_reader_holds_the_grid(
            &home.terminal,
            |_| {},
            || looked = first.answer_remote(first.id(), b'1', &handle) == TitleAnswer::NoProcess,
        );
        held && looked
    });
    assert!(waited, "no answer waited for the grid");
}

/// Run `act` while another thread holds the grid for some milliseconds. That thread runs `last` before it lets go.
/// Returns whether it still held the grid when `act` began.
fn while_another_reader_holds_the_grid(
    terminal: &Terminal,
    last: impl FnOnce(&SyncTerminalHandle) + Send,
    act: impl FnOnce(),
) -> bool {
    let handle = terminal.sync_handle();
    let holds = &AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let held = handle.lock_for_test();
            holds.store(true, Ordering::Release);
            std::thread::sleep(Duration::from_millis(10));
            last(&handle);
            holds.store(false, Ordering::Release);
            drop(held);
        });
        while !holds.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        let still_held = holds.load(Ordering::Acquire);
        act();
        still_held
    })
}

#[test]
fn a_first_look_that_cannot_settle_gives_no_request_and_asks_for_a_new_look() {
    let (terminal, _mirror) = Terminal::spawn_synced_mirror(10, 80, 100);
    terminal.set_program_title_for_test(TITLE);
    let last = "No, and tell Codex what to do differently (esc)";
    let rows = format!("{COMMAND}\r\n\r\n$ paint low tide\r\n\r\n› 1. {CONFIRM}\r\n  2. {last}\r\n\r\n{FOOTER}");
    terminal.feed_static_bytes(rows.as_bytes());
    let option = |key: &str, label: &str| PermissionPromptOption {
        key: key.into(),
        send_bytes: key.into(),
        label: label.into(),
        is_default: false,
    };
    let prompt = PermissionPrompt {
        kind: PermissionPromptKind::Command,
        title: COMMAND.into(),
        target: None,
        environment: None,
        description: None,
        fields: Vec::new(),
        code: Some(PermissionPromptCode {
            language: None,
            text: "paint low tide".into(),
            truncated: false,
        }),
        options: vec![option("1", CONFIRM), option("2", last)],
        default_option: None,
    };
    let mut source = TitleSource::default();
    let generation = terminal.prompt_generation();

    let handle = terminal.sync_handle();
    let held = handle.lock_for_test();
    assert!(!source.prove(&terminal, generation, Some(&prompt)));
    assert_eq!(source.look_wait.take(), Some(LOOK_AGAIN), "the grid was busy");
    drop(held);

    terminal.set_program_title_for_test(BLINK);
    assert!(!source.prove(&terminal, generation, Some(&prompt)));
    assert_eq!(source.look_wait.take(), Some(LOOK_AGAIN), "output came during the look");
    assert!(source.permission.is_none());

    // The title of this look is newer than the title that the window knows.
    terminal.set_program_title_for_test("Badge");
    assert!(!source.prove(&terminal, terminal.prompt_generation(), Some(&prompt)));
    assert!(source.permission.is_none(), "the program does not wait any more");

    terminal.set_program_title_for_test(TITLE);
    assert!(source.prove(&terminal, terminal.prompt_generation(), Some(&prompt)));
    assert!(source.permission.is_some());
    assert_eq!(source.look_wait, None);
}
