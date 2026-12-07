//! The opening of a URL, a path or a hyperlink that the person clicked in a terminal.
//!
//! A mirrored panel shows a terminal of the home, so a file that it names is on the home. The click on such a file
//! goes to the application, which gets the file from the home. Each other target opens on this computer.

use egui::Context;
use horizon_core::{Panel, PanelId, Terminal};

const FILE_SCHEME: &str = "file:";

/// A click on a target that names a file of the home, kept until the application takes it.
#[derive(Clone)]
struct HomeFileClick(PanelId, String);

pub(super) fn open_terminal_target(ctx: &Context, panel: &Panel, target: &str) {
    if panel.terminal().is_some_and(Terminal::is_synced_mirror) && names_file(target) {
        ctx.data_mut(|data| data.insert_temp(click_id(), Some(HomeFileClick(panel.id, target.to_owned()))));
        ctx.request_repaint();
        return;
    }
    if let Err(error) = horizon_core::open_url(target) {
        tracing::warn!(%error, %target, "failed to open terminal target");
    }
}

/// The panel and the target of the last click on a file of the home.
pub(crate) fn take_home_file_click(ctx: &Context) -> Option<(PanelId, String)> {
    ctx.data_mut(|data| data.remove_temp::<Option<HomeFileClick>>(click_id()))
        .flatten()
        .map(|HomeFileClick(panel, target)| (panel, target))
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
    ctx.data_mut(|data| data.insert_temp(click_id(), Some(HomeFileClick(panel, target.to_owned()))));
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
        assert_eq!(take_home_file_click(&ctx), Some((PanelId(7), "~/a.png".to_owned())));
        assert!(take_home_file_click(&ctx).is_none());
    }
}
