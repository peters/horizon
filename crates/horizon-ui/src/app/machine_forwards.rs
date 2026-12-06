//! Sidebar port-forwarding controller, inline port prompt, active forward
//! sub-rows, and automatic local Browser panel launch for registered machines.

use std::collections::BTreeSet;
use std::sync::Arc;

use egui::{
    Align2, Button, Color32, Context, CursorIcon, FontId, Key, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    TextEdit, Vec2, pos2,
};
use horizon_core::machine_forward::{
    ActivePortForward, MachinePortForwards, PortForwardId, PortForwardState, PortForwardTarget, parse_forward_port,
};
use horizon_core::{PanelId, PanelKind, PanelOptions};

use crate::theme;

use super::HorizonApp;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum MachineForwardAction {
    OpenPrompt(String),
    ForwardAndOpen(String, u16),
    OpenReadyUrl(String),
}

#[derive(Default)]
struct PortPromptState {
    machine: String,
    input: String,
    error: Option<String>,
    focus_pending: bool,
}

#[derive(Default)]
pub(in crate::app) struct MachinePortForwardsController {
    pub(in crate::app) forwards: Arc<MachinePortForwards>,
    last_seen: Arc<Vec<ActivePortForward>>,
    wake_installed: bool,
    pending_opens: BTreeSet<PortForwardId>,
    prompt: Option<PortPromptState>,
}

impl MachinePortForwardsController {
    pub(in crate::app) const fn has_open_prompt(&self) -> bool {
        self.prompt.is_some()
    }

    /// Vertical height occupied by the inline port prompt (when open) and active
    /// port-forward sub-rows under `machine`.
    pub(in crate::app) fn machine_rows_height(&self, machine: &str) -> f32 {
        let is_m = |n: &str| n.eq_ignore_ascii_case(machine);
        let prompt_height = self
            .prompt
            .as_ref()
            .filter(|p| is_m(&p.machine))
            .map_or(0.0, |p| if p.error.is_some() { 118.0 } else { 90.0 });
        let snap = self.forwards.snapshot();
        let row_count = snap.iter().filter(|f| is_m(&f.machine)).count();
        prompt_height + f32::from(u16::try_from(row_count).unwrap_or(u16::MAX)) * 24.0
    }

    pub(in crate::app) fn stop_machine(&mut self, machine: &str) {
        let eq = |n: &str| n.eq_ignore_ascii_case(machine);
        if self.prompt.as_ref().is_some_and(|p| eq(&p.machine)) {
            self.prompt = None;
        }
        let _ = self.forwards.stop_where(|e| eq(&e.machine));
    }

    pub(in crate::app) fn begin_stop(&mut self) {
        self.pending_opens.clear();
        let _ = self.forwards.stop_where(|_| true);
    }

    pub(in crate::app) fn stop_blocking(&mut self) {
        self.pending_opens.clear();
        self.forwards.stop_all();
    }

    pub(in crate::app) fn render_machine_rows(
        &mut self,
        ui: &mut egui::Ui,
        machine: &str,
        span: (f32, f32, bool),
    ) -> Option<MachineForwardAction> {
        let (gx, right, more) = span;
        let is_m = |n: &str| n.eq_ignore_ascii_case(machine);
        let mut action = None;
        let snap = self.forwards.snapshot();
        let rows: Vec<&ActivePortForward> = snap.iter().filter(|f| is_m(&f.machine)).collect();
        if self.prompt.as_ref().is_some_and(|p| is_m(&p.machine)) {
            let cont = !rows.is_empty() || more;
            action = self.render_prompt_card(ui, (gx, right, cont)).or(action);
        }
        for (pos, fwd) in rows.iter().enumerate() {
            let last = pos + 1 == rows.len() && !more;
            action = self.render_sub_row(ui, fwd, (gx, right, last)).or(action);
        }
        action
    }

    fn render_prompt_card(
        &mut self,
        ui: &mut egui::Ui,
        (gx, right, cont): (f32, f32, bool),
    ) -> Option<MachineForwardAction> {
        let prompt = self.prompt.as_mut()?;
        let (machine, left) = (prompt.machine.clone(), gx + 13.0);
        let height = if prompt.error.is_some() { 118.0 } else { 90.0 };
        let row = ui.allocate_space(Vec2::new(ui.available_width(), height)).1;
        let rect = Rect::from_min_max(pos2(left - 4.0, row.min.y + 2.0), pos2(right, row.max.y - 2.0));

        let gy = if cont { row.max.y } else { rect.center().y };
        paint_guide(ui.painter(), gx, [row.min.y, gy], [rect.min.y + 12.0, left - 4.0]);
        let fill_bg = theme::alpha(theme::PANEL_BG_ALT(), 220);
        ui.painter().rect_filled(rect, 7, fill_bg);
        let border = Stroke::new(1.0_f32, theme::BORDER_SUBTLE());
        ui.painter().rect_stroke(rect, 7, border, StrokeKind::Inside);

        let inner = rect.shrink2(Vec2::new(6.0, 6.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        let edit_id = child.make_persistent_id(("machine_fwd_port_input", machine.as_str()));
        let (mut out, mut cancel, mut submit) = (None, false, false);

        child.horizontal(|ui| {
            let edit = TextEdit::singleline(&mut prompt.input)
                .id(edit_id)
                .hint_text("Port (1-65535)")
                .font(FontId::monospace(11.0))
                .desired_width((inner.width() - 24.0).max(60.0));
            let resp = ui.add(edit);
            if std::mem::take(&mut prompt.focus_pending) {
                resp.request_focus();
            }
            if resp.changed() {
                prompt.error = None;
            }
            if ui.input(|i| i.key_pressed(Key::Escape)) || menu_btn(ui, "\u{00D7}", 13.0, theme::FG_DIM()) {
                cancel = true;
            } else if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                submit = true;
            }
        });

        child.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.spacing_mut().button_padding = Vec2::new(4.0, 2.0);
            for port in [3000_u16, 5173, 8080, 6006] {
                let txt = format!(":{port}");
                let lbl = RichText::new(txt).monospace().size(9.5).color(theme::FG_SOFT());
                if ui.add(Button::new(lbl).corner_radius(4)).clicked() {
                    out = Some(MachineForwardAction::ForwardAndOpen(machine.clone(), port));
                }
            }
        });

        let fill = theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.28);
        let btn = Button::new(RichText::new("Forward & Open").size(11.0).color(theme::FG()))
            .fill(fill)
            .corner_radius(5);
        if child.add_sized(Vec2::new(inner.width(), 22.0), btn).clicked() {
            submit = true;
        }
        if submit {
            if let Ok(port) = parse_forward_port(&prompt.input) {
                out = Some(MachineForwardAction::ForwardAndOpen(machine, port.get()));
            } else {
                prompt.error = Some("Enter a port 1\u{2013}65535".to_owned());
                prompt.focus_pending = true;
            }
        }
        if let Some(err) = &prompt.error {
            child.label(RichText::new(err).size(9.5).color(theme::PALETTE_RED()));
        }
        if cancel {
            self.prompt = None;
            ui.ctx().request_repaint();
        }
        out
    }

    fn render_sub_row(
        &mut self,
        ui: &mut egui::Ui,
        fwd: &ActivePortForward,
        (gx, right, last): (f32, f32, bool),
    ) -> Option<MachineForwardAction> {
        let row = ui.allocate_space(Vec2::new(ui.available_width(), 24.0)).1;
        let (cy, left) = (row.center().y, gx + 13.0);
        let close_rect = Rect::from_center_size(pos2(right - 11.0, cy), Vec2::splat(18.0));
        let stop_id = ui.make_persistent_id(("sidebar_fwd_stop", fwd.id.0));
        let close_resp = ui
            .interact(close_rect, stop_id, Sense::click())
            .on_hover_text("Stop port forward");
        let click_rect = Rect::from_min_max(row.min, pos2(close_rect.min.x - 2.0, row.max.y));
        let row_id = ui.make_persistent_id(("sidebar_fwd_row", fwd.id.0));
        let row_resp = ui
            .interact(click_rect, row_id, Sense::click())
            .on_hover_text(forward_tooltip(fwd));
        let hovered = row_resp.hovered() || close_resp.hovered() || ui.rect_contains_pointer(row);

        let p = ui.painter();
        paint_guide(p, gx, [row.min.y, if last { cy } else { row.max.y }], [cy, gx + 8.0]);
        if hovered {
            let bg = Rect::from_min_max(pos2(left - 5.0, row.min.y + 1.0), pos2(right, row.max.y - 1.0));
            p.rect_filled(bg, 6, theme::alpha(theme::PANEL_BG_ALT(), 170));
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        let fg = if hovered { theme::FG() } else { theme::FG_SOFT() };
        let (arrow_col, dot_col, lbl_col) = match &fwd.state {
            PortForwardState::Ready => (theme::PALETTE_CYAN(), theme::PALETTE_GREEN(), fg),
            PortForwardState::Starting => (theme::PALETTE_YELLOW(), theme::PALETTE_YELLOW(), theme::FG_SOFT()),
            PortForwardState::Failed(_) => (theme::PALETTE_RED(), theme::PALETTE_RED(), theme::PALETTE_RED()),
        };
        let lbl = fwd.port_label();
        paint_mono(p, pos2(left, cy), Align2::LEFT_CENTER, "\u{2197}", 10.5, arrow_col);
        paint_mono(p, pos2(left + 15.0, cy), Align2::LEFT_CENTER, &lbl, 11.0, lbl_col);
        p.circle_filled(Pos2::new(close_rect.min.x - 6.0, cy), 3.0, dot_col);

        let x_col = if close_resp.hovered() {
            p.circle_filled(close_rect.center(), 8.0, theme::alpha(theme::BORDER_STRONG(), 160));
            theme::FG()
        } else if hovered || fwd.state.is_failed() {
            theme::FG_SOFT()
        } else {
            theme::alpha(theme::FG_DIM(), 160)
        };
        paint_mono(p, close_rect.center(), Align2::CENTER_CENTER, "\u{00D7}", 13.0, x_col);

        let mut stop = close_resp.clicked();
        let popup = egui::Popup::context_menu(&row_resp)
            .kind(egui::PopupKind::Tooltip)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let layer = egui::LayerId::new(egui::Order::Tooltip, popup.get_id());
        let shown = popup.show(|ui| {
            let _timing = crate::desktop_profile::menu("forward");
            if menu_btn(ui, "Stop port forward", 12.0, theme::PALETTE_RED()) {
                stop = true;
                ui.close();
            }
        });
        if shown.is_some() {
            let ctx = &row_resp.ctx;
            ctx.memory_mut(|m| m.areas_mut().set_sublayer(row_resp.layer_id, layer));
        }
        if stop {
            self.pending_opens.remove(&fwd.id);
            let _ = self.forwards.stop(fwd.id);
            ui.ctx().request_repaint();
            return None;
        }
        row_resp.clicked().then(|| match &fwd.state {
            PortForwardState::Ready => MachineForwardAction::OpenReadyUrl(fwd.local_url()),
            PortForwardState::Starting | PortForwardState::Failed(_) => {
                MachineForwardAction::ForwardAndOpen(fwd.machine.clone(), fwd.remote_port)
            }
        })
    }
}

fn paint_mono(p: &egui::Painter, pos: Pos2, align: Align2, text: &str, size: f32, col: Color32) {
    p.text(pos, align, text, FontId::monospace(size), col);
}

fn paint_guide(p: &egui::Painter, gx: f32, y: [f32; 2], tick: [f32; 2]) {
    let g = Stroke::new(1.0_f32, theme::alpha(theme::BORDER_STRONG(), 180));
    p.line_segment([pos2(gx, y[0]), pos2(gx, y[1])], g);
    p.line_segment([pos2(gx, tick[0]), pos2(tick[1], tick[0])], g);
}

fn menu_btn(ui: &mut egui::Ui, label: &str, size: f32, color: Color32) -> bool {
    ui.add(Button::new(RichText::new(label).size(size).color(color)).frame(false))
        .clicked()
}

fn forward_tooltip(fwd: &ActivePortForward) -> String {
    let (m, rp, lp) = (&fwd.machine, fwd.remote_port, fwd.local_port);
    match &fwd.state {
        PortForwardState::Ready => {
            format!("{m} \u{00B7} 127.0.0.1:{lp} \u{2192} 127.0.0.1:{rp}\nClick to open in Browser")
        }
        PortForwardState::Starting => format!("{m} \u{00B7} starting tunnel for :{rp}\u{2026}"),
        PortForwardState::Failed(r) => format!("{m} \u{00B7} :{rp} failed\n{r}\nClick to retry or \u{00D7} to stop"),
    }
}

fn url_matches_loopback_origin(candidate: &str, origin: &str) -> bool {
    candidate == origin
        || candidate
            .strip_prefix(origin)
            .is_some_and(|r| matches!(r.as_bytes().first(), Some(b'/' | b'?' | b'#')))
}

impl HorizonApp {
    pub(in crate::app) fn poll_machine_forwards(&mut self, ctx: &Context) -> bool {
        if !self.machine_forwards.wake_installed {
            let wake_ctx = ctx.clone();
            self.machine_forwards
                .forwards
                .set_on_change(Arc::new(move || wake_ctx.request_repaint()));
            self.machine_forwards.wake_installed = true;
        }
        let reg = || {
            self.remote_hosts_catalog
                .hosts
                .iter()
                .filter(|h| h.sources.machines_file)
        };
        if !self.machine_forwards.forwards.snapshot().is_empty() {
            let _ = self.machine_forwards.forwards.retain_hosts(reg());
        }
        if self
            .machine_forwards
            .prompt
            .as_ref()
            .is_some_and(|p| !reg().any(|h| h.label.eq_ignore_ascii_case(&p.machine)))
        {
            self.machine_forwards.prompt = None;
        }

        let next = self.machine_forwards.forwards.snapshot();
        if Arc::ptr_eq(&self.machine_forwards.last_seen, &next) {
            return false;
        }
        self.machine_forwards.last_seen = Arc::clone(&next);
        self.machine_forwards
            .pending_opens
            .retain(|id| next.iter().any(|e| e.id == *id && !e.state.is_failed()));
        for e in next.iter() {
            if e.state.is_ready() && self.machine_forwards.pending_opens.remove(&e.id) {
                let _ = self.open_or_focus_local_browser_url(ctx, &e.local_url(), true);
            }
        }
        true
    }

    pub(in crate::app) fn apply_machine_forward_action(&mut self, ctx: &Context, action: &MachineForwardAction) {
        match action {
            MachineForwardAction::OpenPrompt(m) => {
                self.machine_forwards.prompt = Some(PortPromptState {
                    machine: m.clone(),
                    focus_pending: true,
                    ..Default::default()
                });
                ctx.request_repaint();
            }
            MachineForwardAction::ForwardAndOpen(machine, port) => {
                let existed =
                    self.machine_forwards.forwards.snapshot().iter().any(|e| {
                        e.machine.eq_ignore_ascii_case(machine) && e.remote_port == *port && e.state.is_ready()
                    });
                let started = self
                    .remote_hosts_catalog
                    .find(machine)
                    .cloned()
                    .ok_or_else(|| horizon_core::Error::State("Machine is not registered".to_owned()))
                    .and_then(|host| PortForwardTarget::from_remote_host(&host, *port))
                    .and_then(|t| self.machine_forwards.forwards.start(t));
                let id = match started {
                    Ok(id) => id,
                    Err(err) => {
                        tracing::warn!(machine = %machine, port = *port, error = %err, "port forward start failed");
                        let msg = match err {
                            horizon_core::Error::State(m) => m,
                            other => other.to_string(),
                        };
                        self.machine_forwards.prompt = Some(PortPromptState {
                            machine: machine.clone(),
                            input: port.to_string(),
                            error: Some(msg),
                            focus_pending: true,
                        });
                        ctx.request_repaint();
                        return;
                    }
                };
                self.machine_forwards.prompt = None;
                let snap = self.machine_forwards.forwards.snapshot();
                if let Some(ready) = snap.iter().find(|e| e.id == id && e.state.is_ready()) {
                    let _ = self.open_or_focus_local_browser_url(ctx, &ready.local_url(), !existed);
                } else {
                    self.machine_forwards.pending_opens.insert(id);
                }
                ctx.request_repaint();
            }
            MachineForwardAction::OpenReadyUrl(url) => {
                let _ = self.open_or_focus_local_browser_url(ctx, url, false);
            }
        }
    }

    pub(in crate::app) fn open_or_focus_local_browser_url(
        &mut self,
        ctx: &Context,
        url: &str,
        navigate_existing: bool,
    ) -> Option<PanelId> {
        if let Some(id) = self.find_local_browser_panel_at_origin(url) {
            if let Some(b) = self.board.panel_mut(id).and_then(|p| p.browser_mut())
                && (navigate_existing || b.navigation_error.is_some())
            {
                let _ = b.submit_navigation(url);
            }
            self.board.focus(id);
            self.reveal_selected_panel(ctx, id);
            return Some(id);
        }
        let ws = self.resolve_active_local_workspace(ctx, None);
        let opts = PanelOptions {
            name: Some("Browser".to_owned()),
            kind: PanelKind::Browser,
            command: Some(url.to_owned()),
            browser_config: Some(self.template_config.browser.clone()),
            ..PanelOptions::default()
        };
        let id = self.create_panel_with_options(opts, ws).ok()?;
        self.reveal_new_panel(ctx, ws, id);
        self.mark_runtime_dirty();
        Some(id)
    }

    fn find_local_browser_panel_at_origin(&self, origin: &str) -> Option<PanelId> {
        let eq = |u: &str| url_matches_loopback_origin(u, origin);
        let is_match = |p: &horizon_core::Panel| -> bool {
            p.kind == PanelKind::Browser
                && p.browser().is_some_and(|b| {
                    !b.is_remote()
                        && !b.is_remote_host()
                        && (eq(b.display_url())
                            || b.committed_url_for_persistence().is_some_and(eq)
                            || p.launch_command.as_deref().is_some_and(eq))
                })
        };
        self.board
            .active_workspace
            .and_then(|ws| self.board.panels.iter().find(|p| p.workspace_id == ws && is_match(p)))
            .or_else(|| self.board.panels.iter().find(|p| is_match(p)))
            .map(|p| p.id)
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener};
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use egui::Context;
    use horizon_core::machine_forward::MachinePortForwards;
    use horizon_core::{PanelKind, RegisteredMachine, RemoteHostCatalog};

    use super::{HorizonApp, MachineForwardAction, url_matches_loopback_origin};
    use crate::app::test_support::{drawn_texts, end_board_programs, raw_input, test_app};
    use crate::test_egui::DiscardTextures;

    fn sidebar_texts(ctx: &Context, app: &mut HorizonApp) -> Vec<String> {
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx
                .run_ui(raw_input([1400.0, 900.0], None), |ui| app.render_sidebar(ui.ctx()))
                .discard_textures();
        }
        drawn_texts(&out).into_iter().map(|d| d.text).collect()
    }

    #[test]
    fn origin_matcher_and_forward_and_open_launch_focus_and_cleanup() {
        let oks = "http://127.0.0.1:3000 http://127.0.0.1:3000/ http://127.0.0.1:3000/app?x=1";
        assert!(
            oks.split_whitespace()
                .all(|u| url_matches_loopback_origin(u, "http://127.0.0.1:3000"))
        );
        for bad in ["http://127.0.0.1:30000/", "http://localhost:3000/"] {
            assert!(!url_matches_loopback_origin(bad, "http://127.0.0.1:3000"));
        }
        if std::process::Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let (temp, mut app) = test_app();
        let script = temp.path().join("standin-ssh.py");
        let code = "#!/usr/bin/env python3\nimport socket, sys\n\
_, lp, _, _ = sys.argv[sys.argv.index('-L') + 1].split(':')\n\
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)\n\
s.bind(('127.0.0.1', int(lp))); s.listen(4)\n\
while True: c, _ = s.accept(); c.close()\n";
        std::fs::write(&script, code).expect("standin");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        let forwards = Arc::new(MachinePortForwards::with_program(script.display().to_string()));
        app.machine_forwards.forwards = Arc::clone(&forwards);
        app.board.active_workspace = Some(app.board.create_workspace("Work"));
        let mut catalog = RemoteHostCatalog::default();
        let json = r#"{"name":"dev-box","host":"127.0.0.1","port":2222}"#;
        let reg: RegisteredMachine = serde_json::from_str(json).expect("reg");
        catalog.replace_registered_machines(vec![reg], None);
        app.remote_hosts_catalog = catalog;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("p");
        let port = listener.local_addr().expect("a").port();
        drop(listener);
        let ctx = Context::default();

        app.apply_machine_forward_action(&ctx, &MachineForwardAction::OpenPrompt("dev-box".into()));
        assert!(app.machine_forwards.has_open_prompt());
        assert!(sidebar_texts(&ctx, &mut app).iter().any(|t| t == "Forward & Open"));

        app.apply_machine_forward_action(&ctx, &MachineForwardAction::ForwardAndOpen("dev-box".into(), port));
        assert!(!app.machine_forwards.has_open_prompt());

        let deadline = Instant::now() + Duration::from_secs(5);
        while app.board.panels.is_empty() {
            assert!(Instant::now() < deadline);
            let _ = app.poll_machine_forwards(&ctx);
            std::thread::sleep(Duration::from_millis(20));
        }
        let (browser_id, url) = (app.board.panels[0].id, format!("http://127.0.0.1:{port}"));
        assert_eq!(app.board.panels.len(), 1);
        assert_eq!(app.board.panels[0].kind, PanelKind::Browser);
        let b = app.board.panels[0].browser().expect("browser");
        assert!(b.display_url().starts_with(&url));
        assert!(sidebar_texts(&ctx, &mut app).iter().any(|t| t == &format!(":{port}")));

        app.apply_machine_forward_action(&ctx, &MachineForwardAction::OpenReadyUrl(url.clone()));
        assert_eq!((app.board.panels.len(), app.board.focused), (1, Some(browser_id)));
        let _ = app.board.panels[0]
            .browser_mut()
            .expect("b")
            .submit_navigation(&format!("{url}/stale-a"));

        app.remote_hosts_catalog.hosts[0].ssh_connection.port = Some(2223);
        let _ = app.poll_machine_forwards(&ctx);
        assert!(forwards.snapshot().is_empty());
        let stop_dl = Instant::now() + Duration::from_secs(3);
        while forwards.active_worker_count() > 0 && Instant::now() < stop_dl {
            std::thread::sleep(Duration::from_millis(20));
        }

        let reg_b: RegisteredMachine =
            serde_json::from_str(r#"{"name":"dev-b","host":"127.0.0.1","port":2224}"#).expect("b");
        app.remote_hosts_catalog.replace_registered_machines(vec![reg_b], None);
        app.apply_machine_forward_action(&ctx, &MachineForwardAction::ForwardAndOpen("dev-b".into(), port));
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.board.panels[0]
            .browser()
            .expect("b")
            .display_url()
            .ends_with("/stale-a")
        {
            assert!(Instant::now() < deadline);
            let _ = app.poll_machine_forwards(&ctx);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(app.board.panels.len(), 1);
        app.remote_hosts_catalog.hosts[0].ssh_connection.port = Some(0);
        app.apply_machine_forward_action(&ctx, &MachineForwardAction::ForwardAndOpen("dev-b".into(), port));
        assert!(app.machine_forwards.has_open_prompt());
        assert!(
            sidebar_texts(&ctx, &mut app)
                .iter()
                .any(|t| t == "SSH port 0 is invalid")
        );

        app.machine_forwards.stop_blocking();
        assert_eq!(forwards.active_worker_count(), 0);
        end_board_programs(&mut app);
    }
}
