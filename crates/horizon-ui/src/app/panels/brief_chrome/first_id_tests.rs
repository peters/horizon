//! The first buttons of a request make the terminal smaller. The request then has one ID from its start.
use std::path::Path;
use std::time::{Duration, Instant};

use egui::{Pos2, RawInput, Rect, Vec2};
use horizon_core::agent_work::BlockedCause;
use horizon_core::{
    Attention, Panel, PanelContent, PanelId, PanelKind, PanelOptions, PanelView, Terminal, WorkspaceId,
};

use super::HorizonApp;
use super::first_id::{FIRST_ID_LIMIT, FirstId};
use super::title_row_tests::{CUT_HISTORY, HISTORY, MENU, WAITS};
use crate::app::test_support::test_app;
use crate::terminal_widget::spend_frame_resize_budget;
use crate::test_egui::DiscardTextures;

/// More than the smallest grid of an agent panel, so the row of the buttons takes terminal rows.
const ROWS: u16 = 36;
/// The rows above the history and the menu in a terminal of [`ROWS`] rows.
const EARLIER_ROWS: usize = 18;
const TICK: Duration = Duration::from_millis(16);
/// A program draws its menu again some time after the size changed.
const REDRAW_TAKES: Duration = Duration::from_millis(300);
const PATIENCE: Duration = Duration::from_secs(8);

/// A reason that the terminal keeps its size although its place has another one.
#[derive(Clone, Copy, PartialEq)]
enum Late {
    /// The zoom of the canvas changes in each frame.
    Zoom,
    /// Other terminals used the time that a frame has for new sizes.
    Budget,
}

/// What a lower terminal does with an open menu until the program draws it again.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Menu {
    /// The menu stays complete, and the program draws the same last rows, as Codex does.
    Stays,
    /// The cursor is in the first row, so no row can leave at the top. The terminal cuts the last rows of the menu, and
    /// the program draws other rows above it.
    IsCut,
}

/// One panel in a window that draws it, with the steps of a frame in the order of the application.
struct Window {
    temp: tempfile::TempDir,
    app: HorizonApp,
    ctx: egui::Context,
    id: PanelId,
    /// The ID that the last catalog gives to away devices.
    published: Option<String>,
    /// Each ID that a catalog or the buttons had, in the order of the first time.
    seen: Vec<String>,
    draws: bool,
    late: Option<Late>,
    /// A slow computer does not reach the limit of the wait.
    limit_is_ahead: bool,
    menu: Menu,
}

impl Window {
    /// `add` gives the panel to the workspace.
    fn with(add: impl FnOnce(&mut HorizonApp, WorkspaceId, &Path) -> PanelId) -> Self {
        let (temp, mut app) = test_app();
        let workspace = app.board.create_workspace("Studio");
        let id = add(&mut app, workspace, temp.path());
        let panel = app.board.panel_mut(id).expect("panel");
        panel.set_view(PanelView::Terminal);
        panel.layout.position = [40.0, 40.0];
        Self {
            temp,
            app,
            ctx: egui::Context::default(),
            id,
            published: None,
            seen: Vec::new(),
            draws: true,
            late: None,
            limit_is_ahead: true,
            menu: Menu::Stays,
        }
    }

    fn new() -> Self {
        Self::with_menu(Menu::Stays)
    }

    fn with_menu(menu: Menu) -> Self {
        let mut window = Self::with(add_still_panel);
        window.menu = menu;
        for height in (600..900_u16).step_by(4) {
            window.app.board.panel_mut(window.id).expect("panel").layout.size = [1200.0, f32::from(height)];
            window.frame();
            if window.rows() == ROWS {
                return window;
            }
        }
        panic!("no height gives {ROWS} rows");
    }

    fn terminal(&self) -> &Terminal {
        let panel = self.app.board.panel(self.id).expect("panel");
        panel.terminal().expect("terminal")
    }

    fn rows(&self) -> u16 {
        self.terminal().rows()
    }

    /// The menu ends at the bottom.
    fn draw(&self, title: &str, rows: &str) {
        let (fewer, cursor) = match self.menu {
            Menu::Stays => (ROWS.saturating_sub(self.rows()), "\x1b[5A"),
            Menu::IsCut => (0, "\x1b[H"),
        };
        let earlier = "earlier work\n".repeat(EARLIER_ROWS - usize::from(fewer));
        let text = format!("\x1b[2J\x1b[3J\x1b[H\x1b]0;{title}\x07{earlier}{rows}{cursor}").replace('\n', "\r\n");
        self.terminal().feed_static_bytes(text.as_bytes());
    }

    fn note(&mut self, id: Option<String>) {
        if let Some(id) = id
            && !self.seen.contains(&id)
        {
            self.seen.push(id);
        }
    }

    fn publish(&mut self) {
        let _ = self.app.board.process_output();
        let title = self.terminal().title().to_owned();
        self.app.board.panel_mut(self.id).expect("panel").terminal_title = title;
        if let Some(catalog) = self.app.next_sync_catalog() {
            let prompt = catalog.panels[0].active_prompt.as_ref();
            self.published = prompt.map(|prompt| prompt.prompt_id.clone());
        }
        self.note(self.published.clone());
    }

    fn button(&self) -> Option<String> {
        self.app.panel_prompt_state(self.id).map(|state| state.prompt_id)
    }

    /// Publishes, proves and then draws. Gives the ID of the buttons that this frame draws.
    fn frame(&mut self) -> Option<String> {
        self.publish();
        let ctx = self.ctx.clone();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 1000.0))),
            ..RawInput::default()
        };
        let zoom = &mut self.app.canvas_view.zoom;
        *zoom = match (self.late == Some(Late::Zoom), *zoom < 0.65) {
            (false, _) => 1.0,
            (true, true) => 0.7,
            (true, false) => 0.6,
        };
        if self.limit_is_ahead
            && let Some(first) = self.first_id()
        {
            first.since = Instant::now();
        }
        let mut button = None;
        let _ = ctx
            .run_ui(input, |ui| {
                self.app.refresh_attention(ui.ctx());
                button = self.button();
                if self.late == Some(Late::Budget) {
                    spend_frame_resize_budget(ui.ctx());
                }
                if self.draws {
                    self.app.render_panels(ui.ctx());
                }
            })
            .discard_textures();
        self.note(button.clone());
        std::thread::sleep(TICK);
        button
    }

    fn first_id(&mut self) -> Option<&mut FirstId> {
        let galleys = &mut self.app.panel_render_caches.brief_galleys;
        galleys.first_ids.get_mut(&self.id)
    }

    fn local_id(&self) -> &str {
        &self.app.board.panel(self.id).expect("panel").local_id
    }

    /// The ID of the proved menu, also before its publication.
    fn proved(&self) -> Option<String> {
        let source = self.app.attention.board();
        source
            .title_permission(self.local_id())
            .map(|open| open.id().to_owned())
    }

    fn has_row(&self) -> bool {
        self.app.panel_prompt_bar_height(self.id) > 0.0
    }

    /// Opens a request and runs until the frame of its proof.
    fn open(&mut self) -> String {
        self.draw(WAITS, &format!("{HISTORY}{MENU}"));
        self.until_proved()
    }

    fn until_proved(&mut self) -> String {
        let end = Instant::now() + PATIENCE;
        loop {
            let button = self.frame();
            if let Some(proved) = self.proved() {
                assert!(button.is_none_or(|button| button == proved));
                return proved;
            }
            assert!(Instant::now() < end, "the menu has no proof");
        }
    }

    /// Runs at least `time` and until the request has buttons.
    /// The program draws its menu again after the last change of the size and after each later one.
    fn run_after_resize(&mut self, time: Duration) {
        let end = Instant::now() + time;
        let mut rows = self.rows();
        let mut redraw = Some(Instant::now() + REDRAW_TAKES);
        while Instant::now() < end || self.button().is_none() {
            assert!(Instant::now() < end + PATIENCE, "the request has no buttons");
            self.frame();
            if self.rows() != rows {
                rows = self.rows();
                redraw = Some(Instant::now() + REDRAW_TAKES);
            }
            if redraw.is_some_and(|due| Instant::now() >= due) {
                redraw = None;
                let history = match self.menu {
                    Menu::Stays => HISTORY,
                    Menu::IsCut => CUT_HISTORY,
                };
                self.draw(WAITS, &format!("{history}{MENU}"));
            }
        }
    }

    fn run_for(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.frame();
        }
    }

    /// Runs until the request has buttons. The program draws nothing in this time.
    fn until_button(&mut self) -> String {
        let end = Instant::now() + PATIENCE;
        loop {
            if let Some(button) = self.frame() {
                return button;
            }
            assert!(Instant::now() < end, "the request has no buttons");
        }
    }
}

/// The test draws on this panel. Nothing takes its input.
fn add_still_panel(app: &mut HorizonApp, workspace: WorkspaceId, _: &Path) -> PanelId {
    let id = PanelId(134);
    let terminal = Terminal::new_static(ROWS, 113, 1000, false, b"", false);
    let panel = Panel::from_content(id, workspace, PanelKind::Codex, PanelContent::Terminal(terminal));
    app.board.panels.push(panel);
    app.board.workspace_mut(workspace).expect("workspace").add_panel(id);
    id
}

/// A program that shows the menu and writes the bytes of its input to `key`.
fn add_program(app: &mut HorizonApp, workspace: WorkspaceId, dir: &Path) -> PanelId {
    let (screen, script, key) = (dir.join("screen"), dir.join("agent.sh"), dir.join("key"));
    let text = format!("\x1b]0;{WAITS}\x07{HISTORY}{MENU}").replace('\n', "\r\n");
    std::fs::write(&screen, text).expect("screen");
    let steps = format!(
        "stty raw -echo\ncat '{}'\nexec cat > '{}'\n",
        screen.display(),
        key.display()
    );
    std::fs::write(&script, steps).expect("script");
    let options = PanelOptions {
        kind: PanelKind::Codex,
        command: Some("/bin/sh".to_owned()),
        args: vec![script.display().to_string()],
        rows: 30,
        cols: 113,
        ..PanelOptions::default()
    };
    app.board.create_panel(options, workspace).expect("panel")
}

/// A new panel with a request whose row of buttons made the terminal three rows lower.
fn lower_window(menu: Menu) -> Window {
    let mut window = Window::with_menu(menu);
    window.draw(WAITS, &format!("{HISTORY}{MENU}"));
    let end = Instant::now() + PATIENCE;
    while window.rows() == ROWS {
        assert!(Instant::now() < end, "the row of the buttons takes no place");
        window.frame();
    }
    assert_eq!(
        window.rows(),
        ROWS - 3,
        "the redraw of the program is for three rows less"
    );
    window
}

#[test]
fn sync_title_permission_first_id_is_the_only_one_of_a_drawn_panel() {
    let mut window = lower_window(Menu::Stays);
    let button = window.until_button();
    window.run_after_resize(Duration::from_secs(2));
    assert_eq!(window.button(), Some(button), "an equal drawing keeps the request");
    assert_eq!(window.published, window.button());
    assert_eq!(window.seen.len(), 1, "{:?}", window.seen);
}

#[test]
fn sync_title_permission_first_id_is_the_only_one_when_the_menu_is_cut_until_the_redraw() {
    let mut window = lower_window(Menu::IsCut);
    window.run_for(REDRAW_TAKES);
    assert!(window.button().is_none(), "a cut menu has no buttons");
    window.run_after_resize(Duration::from_secs(2));
    assert!(window.button().is_some(), "the request has no buttons");
    assert_eq!(window.published, window.button());
    assert_eq!(window.seen.len(), 1, "{:?}", window.seen);
}

/// A menu that is about as high as the terminal gets other rows at a new size.
#[test]
fn sync_title_permission_first_id_ends_when_the_drawing_at_the_new_size_has_other_text() {
    let mut window = Window::new();
    window.open();
    let first = window.until_button();
    assert_eq!(window.rows(), ROWS - 3);
    window.draw(WAITS, &format!("{CUT_HISTORY}{MENU}"));
    let end = Instant::now() + PATIENCE;
    while window.button().is_none_or(|button| button == first) {
        assert!(Instant::now() < end, "the new drawing has no buttons");
        window.frame();
    }
    window.run_for(Duration::from_millis(500));
    assert_eq!(window.published, window.button());
    assert_eq!(window.seen.len(), 2, "{:?}", window.seen);
}

#[test]
fn sync_title_permission_first_id_waits_but_the_alert_and_the_state_do_not() {
    let mut window = Window::new();
    window.open();
    assert!(window.button().is_none() && window.has_row());
    let panel = window.app.board.panel(window.id).expect("panel");
    assert_eq!(window.app.panel_attention_and_since(panel).0, Attention::NeedsYou);
    let source = window.app.attention.board();
    assert_eq!(
        source.needs_you_cause(window.local_id()),
        Some(BlockedCause::Permission)
    );
    let alerts = window.app.collect_push_alert_prompts();
    assert_eq!(alerts.len(), 1);
    assert_eq!(
        Some(alerts[0].prompt_id.as_str()),
        source.needs_you_prompt_id(window.local_id())
    );
    let catalog = window.app.next_sync_catalog().expect("the state goes out");
    assert!(catalog.panels[0].active_prompt.is_none() && catalog.panels[0].title_permission.is_none());
    let state = catalog.panels[0].summary.attention;
    assert_eq!(
        state,
        horizon_core::Config::to_sync_attention(false, Attention::NeedsYou) as i32
    );
}

#[test]
fn sync_title_permission_first_id_goes_out_in_the_first_pass_without_a_window() {
    let mut window = Window::new();
    window.draws = false;
    window.frame();
    let proved = window.open();
    assert_eq!(window.button(), Some(proved.clone()), "nothing draws the panel");
    window.frame();
    assert_eq!(window.published, Some(proved));
}

/// An agent panel has a smallest grid. A low panel thus keeps its size when the row takes its place.
#[test]
fn sync_title_permission_first_id_goes_out_one_frame_later_when_the_size_stays() {
    let mut window = Window::new();
    window.app.board.panel_mut(window.id).expect("panel").layout.size[1] = 500.0;
    window.frame();
    window.frame();
    let grid = window.rows();
    let proved = window.open();
    assert!(window.button().is_none() && window.has_row());
    assert_eq!(window.frame(), Some(proved.clone()), "the size did not change");
    window.frame();
    assert_eq!(window.published, Some(proved.clone()));
    let end = Instant::now() + Duration::from_secs(1);
    while Instant::now() < end {
        assert_eq!(window.frame(), Some(proved.clone()));
    }
    assert_eq!((window.rows(), window.seen.len()), (grid, 1));
}

#[test]
fn sync_title_permission_first_id_waits_for_a_late_size_change() {
    first_id_waits_for(Late::Zoom);
}

#[test]
fn sync_title_permission_first_id_waits_for_the_size_changes_of_other_terminals() {
    first_id_waits_for(Late::Budget);
}

fn first_id_waits_for(late: Late) {
    for menu in [Menu::Stays, Menu::IsCut] {
        first_id_waits_with(late, menu);
    }
}

fn first_id_waits_with(late: Late, menu: Menu) {
    let mut window = Window::with_menu(menu);
    window.late = Some(late);
    window.open();
    for _ in 0..20 {
        assert!(window.frame().is_none(), "the size of the terminal still changes");
        assert!(window.published.is_none() && window.has_row());
    }
    assert_eq!(window.rows(), ROWS);
    window.late = None;
    let end = Instant::now() + PATIENCE;
    while window.rows() == ROWS {
        assert!(Instant::now() < end, "the size does not change");
        assert!(window.frame().is_none());
    }
    window.run_after_resize(Duration::from_secs(2));
    assert!(window.button().is_some());
    assert_eq!(window.seen.len(), 1, "{:?}", window.seen);
}

#[test]
fn sync_title_permission_first_id_waits_no_longer_than_its_limit() {
    let mut window = Window::new();
    window.late = Some(Late::Zoom);
    let proved = window.open();
    window.limit_is_ahead = false;
    let limit = window.first_id().expect("held").since + FIRST_ID_LIMIT;
    loop {
        let after_limit = Instant::now() >= limit;
        if window.frame().is_some() {
            break;
        }
        assert!(!after_limit, "the open request gets no buttons");
    }
    assert!(Instant::now() >= limit, "the ID went out too early");
    assert_eq!((window.button(), window.rows()), (Some(proved), ROWS));
}

#[test]
fn sync_title_permission_first_id_goes_out_when_the_window_stops_drawing() {
    let mut window = Window::new();
    window.late = Some(Late::Zoom);
    let proved = window.open();
    assert!(window.frame().is_none());
    window.draws = false;
    // This pass still sees the last draw. The next one does not.
    assert!(window.frame().is_none());
    assert_eq!(window.frame(), Some(proved.clone()));
    // The pass that publishes asks for the next one, which gives the ID to away devices.
    window.frame();
    let causes = window.ctx.repaint_causes();
    assert!(
        causes.iter().any(|cause| cause.file.ends_with("first_id.rs")),
        "{causes:?}"
    );
    assert_eq!(window.published, Some(proved));
}

#[test]
fn sync_title_permission_first_id_takes_no_answer_before_it_goes_out() {
    let mut window = Window::with(add_program);
    window.app.board.panel_mut(window.id).expect("panel").layout.size = [1200.0, 500.0];
    let proved = window.until_proved();
    let keys = window.temp.path().join("key");
    assert!(window.button().is_none() && window.has_row());
    assert!(!window.app.answer_title_permission(window.id, &proved, b'1'));
    assert_eq!(window.frame(), Some(proved.clone()), "an input ends the request");
    assert_eq!(std::fs::read(&keys).unwrap_or_default(), b"");
    assert!(window.app.answer_title_permission(window.id, &proved, b'1'));
    let end = Instant::now() + PATIENCE;
    while std::fs::read(&keys).unwrap_or_default() != b"1" {
        assert!(Instant::now() < end, "the program gets no key");
        std::thread::sleep(TICK);
    }
}

#[test]
fn sync_title_permission_first_id_of_a_request_that_closes_early_never_goes_out() {
    let mut window = Window::new();
    window.late = Some(Late::Zoom);
    window.open();
    window.draw("⠋ Badge", "• Ran echo badge\n  └ badge\n\n› ");
    let end = Instant::now() + PATIENCE;
    while window.has_row() {
        assert!(Instant::now() < end, "the empty row stays without a request");
        assert!(window.frame().is_none());
    }
    assert!(window.first_id().is_none());
    assert!(window.seen.is_empty(), "{:?}", window.seen);
}

#[test]
fn sync_title_permission_first_id_belongs_to_one_request() {
    for menu in [Menu::Stays, Menu::IsCut] {
        let mut window = Window::with_menu(menu);
        for count in 1..=2 {
            window.open();
            window.run_after_resize(Duration::from_secs(2));
            assert!(window.button().is_some());
            assert_eq!(window.seen.len(), count, "{:?}", window.seen);
            window.draw("Badge", "• Ran echo badge\n  └ badge\n\n› ");
            let end = Instant::now() + PATIENCE;
            while window.has_row() || window.rows() != ROWS {
                assert!(Instant::now() < end, "the first request stays");
                window.frame();
            }
        }
    }
}

#[test]
fn sync_title_permission_first_id_ends_with_a_later_size_change() {
    for menu in [Menu::Stays, Menu::IsCut] {
        let mut window = Window::with_menu(menu);
        window.open();
        window.run_after_resize(Duration::from_secs(2));
        let first = window.button().expect("buttons");
        window.app.board.panel_mut(window.id).expect("panel").layout.size[1] += 60.0;
        let rows = window.rows();
        window.frame();
        assert!(window.rows() > rows);
        window.run_after_resize(Duration::from_secs(2));
        let second = window.button().expect("buttons at the new size");
        assert_ne!(first, second);
        assert_eq!(window.published, Some(second));
    }
}

/// The menu of another command.
fn next_menu() -> String {
    MENU.replace("echo badge", "echo other")
}

#[test]
fn sync_title_permission_first_id_goes_out_with_its_proof_when_the_row_has_its_place() {
    for menu in [Menu::Stays, Menu::IsCut] {
        let mut window = Window::with_menu(menu);
        let first = window.open();
        window.run_after_resize(Duration::from_secs(1));
        window.draw(WAITS, &format!("{CUT_HISTORY}{}", next_menu()));
        let end = Instant::now() + PATIENCE;
        while window.seen.len() < 2 || window.proved().is_none() {
            assert!(Instant::now() < end, "the next menu has no buttons");
            assert_eq!(window.frame(), window.proved(), "no frame has a proof without buttons");
        }
        assert!(!window.seen.contains(&first), "the size changed after this proof");
    }
}

#[test]
fn sync_title_permission_first_id_waits_for_a_late_size_change_also_when_the_row_has_its_place() {
    for menu in [Menu::Stays, Menu::IsCut] {
        let mut window = Window::with_menu(menu);
        window.open();
        window.run_after_resize(Duration::from_secs(1));
        let first = window.button().expect("buttons");
        let rows = window.rows();
        window.late = Some(Late::Zoom);
        window.app.board.panel_mut(window.id).expect("panel").layout.size[1] += 60.0;
        window.frame();
        window.draw(WAITS, &format!("{CUT_HISTORY}{}", next_menu()));
        let end = Instant::now() + PATIENCE;
        while window.proved().is_none_or(|proved| proved == first) {
            assert!(Instant::now() < end, "the next menu has no proof");
            window.frame();
        }
        assert!(window.button().is_none() && window.frame().is_none());
        assert_eq!((window.rows(), window.seen.len()), (rows, 1));
    }
}

#[test]
fn sync_title_permission_first_id_goes_away_with_its_panel() {
    let mut window = Window::new();
    window.open();
    let galleys = &mut window.app.panel_render_caches.brief_galleys;
    galleys.remove_panel(window.id);
    assert!(galleys.first_ids.is_empty());
}
