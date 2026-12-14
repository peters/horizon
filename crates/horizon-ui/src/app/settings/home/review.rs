//! A compact, user-controlled review beside the current conversation.
//! Never reuse a click or an open view across homes or decision tickets.
use super::{Edit, HomePage, SettingsTab, target, widgets};
use crate::app::HorizonApp;
use crate::theme;
use egui::{Color32, Frame, Margin, RichText, Ui};
use horizon_core::mobile_build::Platform;
use horizon_core::mobile_build::testing::{
    Evidence, Outcome, Release, Transfer,
    desk::{Decision, Phase, Review},
};
use horizon_core::sync::SyncDeviceRole;
use horizon_core::{BackgroundWork, PeriodicGate};
use std::time::{Duration, Instant};

pub(in crate::app) struct TestSidebar {
    home: Option<Box<HomePage>>,
    progress: Progress,
    notice: Option<&'static str>,
}

#[derive(Default)]
struct Progress {
    work: BackgroundWork,
    gate: PeriodicGate,
}

impl Progress {
    // Only read while a visible, already approved test is in progress.
    fn remaining(&mut self, phase: Option<Phase>, now: Instant) -> Option<Duration> {
        const INTERVAL: Duration = Duration::from_secs(5);
        if !matches!(phase, Some(Phase::Running | Phase::Stopping)) {
            self.gate.reset();
            return None;
        }
        if self.gate.last().is_none() {
            self.gate.record(&self.work, now);
        }
        Some(self.gate.remaining(&self.work, now, INTERVAL))
    }
}

fn status_text(view: Option<&Review>) -> (&'static str, Color32) {
    let Some(review) = view else {
        return ("App test", theme::FG_SOFT());
    };
    match review.status.phase {
        Phase::AwaitingApproval => ("Review app test", theme::PALETTE_YELLOW()),
        Phase::Running => ("App test running", theme::ACCENT()),
        Phase::Stopping => ("Stopping test…", theme::FG_SOFT()),
        Phase::Finished => ("App test result", theme::ACCENT()),
        _ => ("App test", theme::FG_SOFT()),
    }
}

fn caption(ui: &mut Ui, label: &str) {
    ui.label(RichText::new(label).size(11.).color(theme::FG_SOFT()));
}

fn code(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).monospace().size(11.)).wrap());
}

fn evidence(ui: &mut Ui, record: &Evidence) -> Option<Decision> {
    let (result, color) = match record.outcome {
        Outcome::Visible => ("Passed · visible", theme::PALETTE_GREEN()),
        Outcome::NotVisible => ("Failed · not visible", theme::PALETTE_RED()),
        Outcome::Unknown => ("Result unknown", theme::PALETTE_YELLOW()),
        Outcome::NotStarted => ("Test did not start", theme::FG_SOFT()),
        Outcome::Canceled => ("Test canceled", theme::FG_SOFT()),
        Outcome::Mismatch => ("Device mismatch", theme::PALETTE_RED()),
    };
    ui.colored_label(color, result);
    caption(
        ui,
        match record.transfer {
            Transfer::None => "No upload",
            Transfer::Uploaded => "Build uploaded",
            Transfer::Reused => "Earlier upload reused",
            Transfer::Unknown => "Upload unknown",
        },
    );
    caption(
        ui,
        match record.release {
            Release::Confirmed => "Session release confirmed",
            Release::NoSession => "No session requested",
            Release::Unknown => "Session release unknown",
        },
    );
    if let Some(seconds) = record.duration_seconds {
        caption(ui, &format!("Session · {seconds} s"));
    }
    if let Some(problem) = record.problem {
        caption(ui, &problem.to_string());
    }
    if record.release == Release::Unknown || record.transfer == Transfer::Unknown {
        ui.colored_label(
            theme::PALETTE_YELLOW(),
            "Check the provider dashboard before another test. Stop any open session there.",
        );
        if widgets::secondary_button(ui, "I checked the dashboard").clicked() {
            return Some(Decision::Acknowledge);
        }
    }
    None
}

fn details(ui: &mut Ui, view: &Review) -> Option<Decision> {
    let status = &view.status;
    let build = status.build.as_ref()?;
    let check = status.check.as_ref()?;
    ui.label(RichText::new(&build.project).strong());
    code(ui, &build.identifier);
    caption(
        ui,
        &format!("{} · {}", build.environment.label(), build.package.file_name()),
    );
    let platform = match check.platform {
        Platform::Android => "Android",
        Platform::Ios => "iOS",
    };
    ui.label(format!("{} · {platform} {}", check.phone.name, check.phone.version));
    caption(ui, "Check this visible element");
    code(ui, &check.accessibility_id);
    if let Some(record) = &status.evidence
        && let Some(answer) = evidence(ui, record)
    {
        return Some(answer);
    }
    caption(ui, "Revision");
    code(ui, &build.revision);
    caption(ui, "SHA-256");
    code(ui, &build.sha256);
    ui.add_space(4.);
    match status.phase {
        Phase::AwaitingApproval => {
            let label = if status.reuse {
                caption(ui, "Reuse the previous upload for one paid App Automate session.");
                "Reuse and run"
            } else {
                caption(
                    ui,
                    &format!(
                        "Send {} bytes to App Automate for one paid session. The provider may retain the app and recording.",
                        build.bytes
                    ),
                );
                "Upload and run"
            };
            caption(ui, "Check the account and test environment. Valid for 5 minutes.");
            if widgets::primary_button(ui, label, true).clicked() {
                return Some(Decision::Allow);
            }
            if widgets::secondary_button(ui, "Decline").clicked() {
                return Some(Decision::Decline);
            }
        }
        Phase::Running => {
            caption(
                ui,
                "Keep the test computer running until release is confirmed. Stop takes effect after the current operation.",
            );
            if widgets::danger_button(ui, "Stop test").clicked() {
                return Some(Decision::Stop);
            }
        }
        Phase::Stopping => caption(ui, "Waiting for session status…"),
        _ => {}
    }
    None
}

fn content(ui: &mut Ui, review: Option<&Review>) -> Option<Decision> {
    let Some(view) = review else {
        caption(
            ui,
            "Ask the project agent to test your app on a phone. Review its proposal here before a session starts.",
        );
        return None;
    };
    if !view.valid() {
        caption(ui, "Cannot verify this request. Reload the test.");
        return None;
    }
    ui.push_id(&view.ticket, |ui| details(ui, view)).inner
}

impl TestSidebar {
    fn pause_for_settings(&mut self, settings_open: bool) -> bool {
        let Some(home) = self.home.as_mut().filter(|_| settings_open) else {
            return false;
        };
        // Settings owns the session's single slot. Inspect afresh on return,
        // but never forget the reply to a decision already in flight.
        if !home.writing && (home.snapshot.is_some() || home.pending.is_some()) {
            home.invalidate(None);
            self.progress.gate.reset();
        }
        true
    }

    fn remote(&mut self, ui: &mut Ui) {
        let Some(page) = &mut self.home else {
            return;
        };
        let pending = page.pending.is_some();
        if pending && (page.writing || page.snapshot.is_none()) {
            caption(ui, "Updating from home…");
            return;
        }
        let mut phase = None;
        if let Some(error) = page.error {
            caption(ui, &error.to_string());
        } else if let Some(snapshot) = page.snapshot.as_ref() {
            if snapshot.tests.is_some_and(|t| t.can_review) {
                match &page.app_review {
                    Ok(view) => {
                        phase = view.as_ref().map(|view| view.status.phase);
                        if view.is_some() {
                            let (label, color) = status_text(view.as_deref());
                            ui.colored_label(color, label);
                        }
                        let answer = ui.add_enabled_ui(!pending, |ui| content(ui, view.as_deref())).inner;
                        if let Some(decision) = answer
                            && let Some(view) = view
                        {
                            page.action = Some(Edit::AppDecision {
                                ticket: view.ticket.clone(),
                                decision,
                            });
                        }
                    }
                    Err(_) => caption(ui, "Could not verify the home response."),
                }
            } else {
                caption(ui, "Update the home to review app tests here.");
            }
        }
        if pending {
            caption(ui, "Updating from home…");
            return;
        }
        let now = Instant::now();
        if let Some(wait) = self.progress.remaining(phase, now) {
            if wait.is_zero() && page.action.is_none() && !ui.input(|i| i.pointer.any_down()) {
                page.action = Some(Edit::Inspect);
            } else if !wait.is_zero() {
                ui.ctx().request_repaint_after(wait);
            }
            if page.action.is_some() {
                self.progress.gate.record(&self.progress.work, now);
            }
        }
    }
}

impl HorizonApp {
    fn test_sidebar_panel(&mut self, ui: &mut Ui, sidebar: &mut TestSidebar, width: f32) {
        ui.spacing_mut().item_spacing.y = 4.;
        if sidebar.pause_for_settings(self.settings.is_some()) {
            caption(ui, "Close Settings to resume test updates.");
            return;
        }
        let current = if let Some(home) = &mut sidebar.home {
            home.update(
                SettingsTab::HomeConnections,
                &self.template_config,
                self.sync.subscriber(),
                ui.ctx(),
            );
            ui.horizontal_wrapped(|ui| {
                caption(ui, &format!("Home · {}", home.name().unwrap_or_default()));
                let ready = home.pending.is_none() && home.action.is_none();
                if ui.add_enabled(ready, egui::Link::new("Refresh")).clicked() {
                    home.action = Some(Edit::Inspect);
                }
            });
            home.app_review.as_ref().ok().and_then(Option::as_deref)
        } else {
            let desk = &mut self.browser_create_host.provider_usage.app_tests;
            desk.poll(&self.board, &self.remote_browser_credentials);
            desk.review()
        };
        // A new proposal opens at the top even if the last one scrolled down to its actions.
        let scroll_id = egui::IdSalt::new(("app-test-review", current.map(|view| &view.ticket)));
        let height = (ui.available_height() * 0.69).clamp(80., 525.);
        egui::ScrollArea::vertical()
            .id_salt(scroll_id)
            .max_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_max_width(width - 10.);
                self.test_sidebar_contents(ui, sidebar);
            });
        if self.settings.is_none() {
            let idle = sidebar.home.as_ref().is_none_or(|page| page.pending.is_none());
            if self.settings_io.is_busy() {
                caption(ui, "Settings are updating…");
            } else if ui.add_enabled(idle, egui::Link::new("Test account settings")).clicked() {
                self.open_test_settings(ui.ctx(), sidebar.home.is_none());
            }
        }
    }

    fn test_sidebar_contents(&mut self, ui: &mut Ui, sidebar: &mut TestSidebar) {
        if sidebar.home.is_some() {
            sidebar.remote(ui);
            if let Some(home) = &mut sidebar.home {
                home.submit(self.sync.subscriber(), ui.ctx());
            }
        } else {
            caption(ui, "This computer");
            let desk = &mut self.browser_create_host.provider_usage.app_tests;
            let review = desk.review();
            if let Some(decision) = content(ui, review)
                && let Some(ticket) = review.map(|view| view.ticket.clone())
            {
                sidebar.notice = desk
                    .decide(&self.board, &self.remote_browser_credentials, &ticket, decision)
                    .err()
                    .map(|_| "This request changed. Check the current test.");
            }
            if let Some(notice) = sidebar.notice {
                caption(ui, notice);
            }
        }
    }

    pub(in crate::app) fn render_test_sidebar(&mut self, ui: &mut Ui, has_project: bool) {
        let local = self.sync.is_local_board_mode();
        let config = &self.template_config;
        let home = target(config);
        if !local && (home.is_none() || config.sync.effective_device_role() != SyncDeviceRole::Full) {
            self.sidebar_chrome.app_test = None;
            return;
        }
        let desk = &self.browser_create_host.provider_usage.app_tests;
        let review = if local { desk.review() } else { None };
        let mut open = self
            .sidebar_chrome
            .app_test
            .take()
            .filter(|sidebar| match &sidebar.home {
                None => local,
                Some(page) => {
                    !local
                        && page
                            .home
                            .as_ref()
                            .zip(home)
                            .is_some_and(|(a, b)| a.id == b.id && a.name == b.name && a.address == b.address)
                }
            });
        if !has_project && review.is_none() && open.is_none() {
            return;
        }
        let (label, color) = status_text(review);
        let width = (ui.available_width() - 24.).max(60.);
        Frame::NONE.inner_margin(Margin::symmetric(12, 4)).show(ui, |ui| {
            ui.set_width(width);
            let edge = if open.is_some() {
                theme::ACCENT()
            } else {
                theme::BORDER_SUBTLE()
            };
            let button = egui::Button::new(RichText::new(label).size(12.).color(color))
                .stroke(egui::Stroke::new(1., edge))
                .fill(theme::PANEL_BG_ALT())
                .corner_radius(7);
            if ui
                .add_sized([width, 28.], button)
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                open = if open.is_some() {
                    None
                } else {
                    Some(TestSidebar {
                        progress: Progress::default(),
                        home: (!local).then(|| Box::new(HomePage::new(&self.template_config))),
                        notice: None,
                    })
                };
            }
            if let Some(sidebar) = &mut open {
                self.test_sidebar_panel(ui, sidebar, width);
            }
        });
        self.sidebar_chrome.app_test = open;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_egui::DiscardTextures;
    use egui::{Context, RawInput, Rect, Shape, pos2, vec2};
    use horizon_core::mobile_build::{
        Build, Environment, Package, Platform,
        testing::{Check, Phone, desk::Status},
    };

    #[test]
    fn sync_test_app_sidebar_yields_the_home_until_settings_closes() {
        let mut sidebar = TestSidebar {
            home: None,
            progress: Progress::default(),
            notice: None,
        };
        assert!(!sidebar.pause_for_settings(true));
        let mut page = HomePage::new(&horizon_core::Config::default());
        page.snapshot = Some(super::super::Snapshot::default());
        let mut running = proposal();
        running.status.phase = Phase::Running;
        page.app_review = Ok(Some(Box::new(running)));
        sidebar.home = Some(Box::new(page));
        assert!(!sidebar.pause_for_settings(false));
        assert!(sidebar.pause_for_settings(true));
        let page = sidebar.home.as_ref().expect("paused");
        assert!(page.snapshot.is_none() && page.action.is_none());
        assert!(matches!(page.app_review, Ok(None)));
        assert!(sidebar.pause_for_settings(true));
        assert!(!sidebar.pause_for_settings(false));
        let page = sidebar.home.as_mut().expect("reopened");
        page.snapshot = Some(super::super::Snapshot::default());
        page.writing = true;
        assert!(sidebar.pause_for_settings(true));
        let page = sidebar.home.as_ref().expect("decision in flight");
        assert!(page.writing && page.snapshot.is_some());
    }

    #[test]
    fn sync_test_app_sidebar_only_refreshes_an_active_job() {
        let mut progress = Progress::default();
        let now = Instant::now();
        for phase in [None, Some(Phase::AwaitingApproval), Some(Phase::Finished)] {
            assert_eq!(progress.remaining(phase, now), None);
            assert_eq!(
                progress.remaining(Some(Phase::Running), now),
                Some(Duration::from_secs(5))
            );
            progress.work.force_gates_due();
            assert_eq!(progress.remaining(Some(Phase::Stopping), now), Some(Duration::ZERO));
        }
    }

    fn proposal() -> Review {
        Review {
            ticket: "a".repeat(32),
            status: Status {
                phase: Phase::AwaitingApproval,
                build: Some(Build {
                    project: "weather".into(),
                    identifier: "net.example.weather.test".into(),
                    revision: "2".repeat(40),
                    sha256: "e".repeat(64),
                    bytes: 92781,
                    environment: Environment::Test,
                    package: Package::Apk,
                }),
                check: Some(Check {
                    platform: Platform::Android,
                    phone: Phone {
                        name: "Demo 18".into(),
                        version: "15".into(),
                    },
                    accessibility_id: "start".into(),
                }),
                reuse: false,
                devices: Vec::new(),
                evidence: None,
                problem: None,
            },
        }
    }

    fn draw(view: &Review) -> String {
        let ctx = Context::default();
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(210., 1400.))),
            ..Default::default()
        };
        let output = ctx
            .run_ui(raw, |ui| {
                ui.set_width(175.);
                assert_eq!(content(ui, Some(view)), None);
                assert!(ui.min_rect().width() <= 210., "{:?}", ui.min_rect());
            })
            .discard_textures();
        output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn sync_test_app_sidebar_offers_only_the_exact_transfer_and_phone() {
        let mut view = proposal();
        let text = draw(&view);
        for field in [
            "weather",
            "app.apk",
            "start",
            "Demo 18",
            "Android 15",
            "92781",
            "SHA-256",
            "Upload and run",
            "Decline",
            "paid",
        ] {
            assert!(text.contains(field), "{field}: {text}");
        }
        assert!(!text.contains(&view.ticket));
        view.status.reuse = true;
        let text = draw(&view);
        assert!(text.contains("Reuse and run") && !text.contains("Upload and run"));
        view.status.phase = Phase::Running;
        let text = draw(&view);
        assert!(text.contains("Stop test") && !text.contains("Reuse and run"));
        view.ticket.clear();
        let text = draw(&view);
        assert!(!text.contains("Stop test") && text.contains("Cannot verify"));
    }

    #[test]
    fn sync_test_app_sidebar_does_not_conflate_outcome_and_release() {
        let mut view = proposal();
        view.status.phase = Phase::Finished;
        view.status.evidence = Some(Evidence {
            outcome: Outcome::Unknown,
            transfer: Transfer::Uploaded,
            release: Release::Unknown,
            duration_seconds: None,
            problem: None,
        });
        let text = draw(&view);
        assert!(text.contains("Result unknown") && text.contains("release unknown") && text.contains("dashboard"));
        assert!(!text.contains("Passed") && !text.contains("Upload and run"));
        view.status.evidence.as_mut().expect("evidence").outcome = Outcome::Visible;
        assert!(draw(&view).contains("Cannot verify"));
        view.status.evidence.as_mut().expect("evidence").release = Release::Confirmed;
        let text = draw(&view);
        assert!(text.contains("Passed") && text.contains("release confirmed") && !text.contains("dashboard"));
        assert!(text.find("release confirmed").expect("release") < text.find("Revision").expect("revision"));
    }

    #[test]
    fn sync_test_app_sidebar_only_accepts_a_click_for_the_displayed_ticket() {
        use egui::{Event, Modifiers, PointerButton};
        let ctx = Context::default();
        let frame = |view: &Review, events: Vec<Event>| {
            let mut answer = None;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(210., 1400.))),
                events,
                ..Default::default()
            };
            let output = ctx
                .run_ui(input, |ui| {
                    ui.set_width(175.);
                    answer = content(ui, Some(view));
                })
                .discard_textures();
            let button = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == "Upload and run" => Some(t.pos + t.galley.size() * 0.5),
                    _ => None,
                })
                .expect("confirmation");
            (answer, button)
        };
        let mut view = proposal();
        let (_, pos) = frame(&view, vec![]);
        let pointer = |pressed| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        assert_eq!(frame(&view, pointer(true)).0, None);
        view.ticket = "b".repeat(32);
        assert_eq!(frame(&view, pointer(false)).0, None);
        assert_eq!(frame(&view, pointer(true)).0, None);
        assert_eq!(frame(&view, pointer(false)).0, Some(Decision::Allow));
        assert_eq!(frame(&view, vec![]).0, None);
    }
}
