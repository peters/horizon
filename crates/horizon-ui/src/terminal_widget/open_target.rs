//! The opening of a URL, a path or a hyperlink that the person clicked in a terminal.
//!
//! A mirrored panel shows a terminal of the home, so a file that it names is on the home. The click on such a file
//! goes to the application, which gets the file from the home. Device Sync handles pairing links locally.

use egui::{Context, ViewportId};
use horizon_core::sync::PairingLink;
use horizon_core::{Panel, PanelId, Terminal};
use zeroize::Zeroizing;

use crate::input::GridPoint;

const FILE_SCHEME: &str = "file:";

/// A click on a target that names a file of the home, kept until the application takes it.
#[derive(Clone)]
struct HomeFileClick(PanelId, String, ViewportId);

#[derive(Clone)]
pub(crate) enum PairingClick {
    Submit(PairingLink),
    Confirm(PairingLink),
    Invalid,
}

fn pairing_click_id() -> egui::Id {
    egui::Id::unique("terminal_pairing_click")
}

pub(crate) fn take_pairing_click(ctx: &Context) -> Option<PairingClick> {
    ctx.data_mut(|data| data.remove_temp::<Option<PairingClick>>(pairing_click_id()))
        .flatten()
}

/// A Ctrl/Cmd-click can act directly only on a literal pairing link at this cell.
pub(crate) fn open_terminal_cell(ctx: &Context, panel: &Panel, point: GridPoint) -> bool {
    let Some(terminal) = panel.terminal() else { return false };
    let Some(target) = terminal.clickable_at_point(point.line, point.column) else {
        return false;
    };
    let target = Zeroizing::new(target);
    open_target(ctx, panel, &target, || {
        terminal.is_plain_url_at_point(point.line, point.column, &target)
    });
    true
}

pub(crate) fn open_terminal_target(ctx: &Context, panel: &Panel, target: &str) {
    open_target(ctx, panel, target, || false);
}

fn open_target(ctx: &Context, panel: &Panel, target: &str, is_literal: impl FnOnce() -> bool) {
    let trimmed = target.trim_ascii_start();
    let horizon_url = trimmed
        .split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("horizon"));
    // A clipped mirror row may have lost the scheme. Never send that code as a home file path.
    let clipped_pair = trimmed
        .get(.."//pair?".len())
        .is_some_and(|s| s.eq_ignore_ascii_case("//pair?"))
        && trimmed.contains("code=");
    if horizon_url || clipped_pair {
        let click = match PairingLink::parse(target) {
            Ok(link) if !target.contains('%') && is_literal() => PairingClick::Submit(link),
            Ok(link) => PairingClick::Confirm(link),
            Err(_) => PairingClick::Invalid,
        };
        ctx.data_mut(|data| data.insert_temp(pairing_click_id(), Some(click)));
        ctx.request_repaint_of(ViewportId::ROOT);
        return;
    }
    #[cfg(test)]
    if record_open_target_for_test(target) {
        return;
    }
    if panel.terminal().is_some_and(Terminal::is_synced_mirror) && names_file(target) {
        let click = HomeFileClick(panel.id, target.to_owned(), ctx.viewport_id());
        ctx.data_mut(|data| data.insert_temp(click_id(), Some(click)));
        ctx.request_repaint();
        return;
    }
    if let Err(error) = horizon_core::open_url(target) {
        tracing::warn!(%error, %target, "failed to open terminal target");
    }
}

#[cfg(test)]
thread_local! {
    static TEST_OPENED_TARGETS: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn record_open_target_for_test(target: &str) -> bool {
    TEST_OPENED_TARGETS.with(|slot| {
        if let Some(list) = slot.borrow_mut().as_mut() {
            list.push(target.to_owned());
            true
        } else {
            false
        }
    })
}

#[cfg(test)]
pub(super) struct OpenTargetCaptureGuard;

#[cfg(test)]
impl OpenTargetCaptureGuard {
    pub(super) fn start() -> Self {
        TEST_OPENED_TARGETS.with(|slot| {
            *slot.borrow_mut() = Some(Vec::new());
        });
        Self
    }

    pub(super) fn take() -> Vec<String> {
        TEST_OPENED_TARGETS.with(|slot| slot.borrow_mut().as_mut().map(std::mem::take).unwrap_or_default())
    }
}

#[cfg(test)]
impl Drop for OpenTargetCaptureGuard {
    fn drop(&mut self) {
        TEST_OPENED_TARGETS.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

/// The panel, the target and the window of the last click on a file of the home.
pub(crate) fn take_home_file_click(ctx: &Context) -> Option<(PanelId, String, ViewportId)> {
    ctx.data_mut(|data| data.remove_temp::<Option<HomeFileClick>>(click_id()))
        .flatten()
        .map(|HomeFileClick(panel, target, viewport)| (panel, target, viewport))
}

/// Whether the target is a URL with the `file` scheme and not a path. A scheme has no fixed case, and the opener
/// of the desktop also takes the form with one slash.
pub(crate) fn is_file_url(target: &str) -> bool {
    target
        .get(..FILE_SCHEME.len())
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case(FILE_SCHEME))
}

#[cfg(test)]
pub(crate) fn put_home_file_click_for_test(ctx: &Context, panel: PanelId, target: &str) {
    let click = HomeFileClick(panel, target.to_owned(), ViewportId::ROOT);
    ctx.data_mut(|data| data.insert_temp(click_id(), Some(click)));
}

fn names_file(target: &str) -> bool {
    target.starts_with('/') || target.starts_with("~/") || is_file_url(target)
}

fn click_id() -> egui::Id {
    egui::Id::unique("terminal_home_file_click")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_file_open_takes_only_targets_that_name_a_file() {
        for target in [
            "/home/u/a.png",
            "~/a.png",
            "file:///home/u/a.png",
            "FILE:///home/u/a.png",
            "File:/home/u/a.png",
            "file://host/a.png",
        ] {
            assert!(names_file(target), "{target}");
        }
        for target in [
            "https://example.com/a.png",
            "mailto:u@example.com",
            "a.png",
            "files://example.com/a.png",
            "fil\u{e9}:/a.png",
            "~user/a.png",
        ] {
            assert!(!names_file(target), "{target}");
        }
    }

    #[test]
    fn sync_file_open_gives_each_click_to_the_application_one_time() {
        let ctx = Context::default();
        assert!(take_home_file_click(&ctx).is_none());
        put_home_file_click_for_test(&ctx, PanelId(7), "~/a.png");
        assert_eq!(
            take_home_file_click(&ctx),
            Some((PanelId(7), "~/a.png".to_owned(), ViewportId::ROOT))
        );
        assert!(take_home_file_click(&ctx).is_none());
    }
}
