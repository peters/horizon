//! The opening of a URL, a path or a hyperlink that the person clicked in a terminal.
//!
//! A mirrored panel shows a terminal of the home, so a file that it names is on the home. The click on such a file
//! goes to the application, which gets the file from the home. A local panel that runs a process on this computer
//! routes a plain path with a supported picture extension to the preview window of the application. A relative picture
//! path resolves against the working directory of the panel. Device Sync handles pairing links locally.

use std::borrow::Cow;
use std::path::Path;

use egui::{Context, ViewportId};
use horizon_conversation::is_supported_image_extension;
use horizon_core::sync::PairingLink;
use horizon_core::{Panel, PanelId, Terminal};

use super::open_gate::{Decision, decide, passes_text_gate, spawn_local_open, uri_scheme};

const FILE_SCHEME: &str = "file:";

/// A click on a target that names a file of the home, kept until the application takes it.
#[derive(Clone)]
struct HomeFileClick(PanelId, String, ViewportId);

/// A click on a local picture path in a terminal, kept until the application takes it.
#[derive(Clone)]
struct LocalPictureClick(PanelId, String, ViewportId);

#[derive(Clone)]
pub(crate) enum PairingClick {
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

/// Whether the text of `panel` comes from a process on this computer, so that a
/// path in it names a file here. An SSH panel or a panel on a machine does not.
pub(crate) fn shows_this_computer(panel: &Panel) -> bool {
    panel.kind != horizon_core::PanelKind::Ssh && panel.ssh_connection.is_none() && panel.machine().is_none()
}

/// Whether Device Sync handles the target as a pairing link.
fn is_pairing_target(target: &str) -> bool {
    let trimmed = target.trim_ascii_start();
    let horizon_url = trimmed
        .split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("horizon"));
    // A clipped mirror row may have lost the scheme. Never send that code as a home file path.
    let clipped_pair = trimmed
        .get(.."//pair?".len())
        .is_some_and(|s| s.eq_ignore_ascii_case("//pair?"));
    horizon_url || clipped_pair
}

/// Whether a click on `target` in `panel` can do something. This is a text check for the hover feedback: it does
/// not examine a file.
pub(super) fn target_is_clickable(panel: &Panel, target: &str) -> bool {
    is_pairing_target(target)
        || (panel.terminal().is_some_and(Terminal::is_synced_mirror) && names_file(target))
        || passes_text_gate(target, panel.local_working_directory().is_some())
}

pub(crate) fn open_terminal_target(ctx: &Context, panel: &Panel, target: &str) {
    if is_pairing_target(target) {
        let click = match PairingLink::parse(target) {
            Ok(link) => PairingClick::Confirm(link),
            Err(_) => PairingClick::Invalid,
        };
        ctx.data_mut(|data| data.insert_temp(pairing_click_id(), Some(click)));
        ctx.request_repaint_of(ViewportId::ROOT);
        return;
    }
    let is_synced_mirror = panel.terminal().is_some_and(Terminal::is_synced_mirror);
    if is_synced_mirror && names_file(target) {
        let click = HomeFileClick(panel.id, target.to_owned(), ctx.viewport_id());
        ctx.data_mut(|data| data.insert_temp(click_id(), Some(click)));
        ctx.request_repaint();
        return;
    }
    if !is_synced_mirror
        && shows_this_computer(panel)
        && let Some(picture) = local_picture_target(target, panel.local_working_directory())
    {
        let click = LocalPictureClick(panel.id, picture.into_owned(), ctx.viewport_id());
        ctx.data_mut(|data| data.insert_temp(local_click_id(), Some(click)));
        ctx.request_repaint();
        return;
    }

    let home = horizon_core::user_home_dir();
    match decide(target, panel.local_working_directory(), home.as_deref()) {
        Decision::OpenUrl(url) => {
            #[cfg(test)]
            if record_open_target_for_test(&url) {
                return;
            }
            if let Err(error) = horizon_core::open_url(&url) {
                tracing::warn!(%error, "failed to open terminal URL");
            }
        }
        Decision::LocalPath(path) => {
            #[cfg(test)]
            if record_open_target_for_test(target) {
                return;
            }
            spawn_local_open(path);
        }
        Decision::Refuse => {
            if let Some(scheme) = uri_scheme(target) {
                tracing::warn!(scheme, "refused terminal target with unsupported URI scheme");
            }
        }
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

/// The panel, the target and the window of the last click on a local picture path.
pub(crate) fn take_local_picture_click(ctx: &Context) -> Option<(PanelId, String, ViewportId)> {
    ctx.data_mut(|data| data.remove_temp::<Option<LocalPictureClick>>(local_click_id()))
        .flatten()
        .map(|LocalPictureClick(panel, target, viewport)| (panel, target, viewport))
}

/// Whether a local picture click is waiting for the application to take it.
pub(crate) fn has_local_picture_click(ctx: &Context) -> bool {
    ctx.data(|data| {
        data.get_temp::<Option<LocalPictureClick>>(local_click_id())
            .flatten()
            .is_some()
    })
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

#[cfg(test)]
pub(crate) fn put_local_picture_click_for_test(ctx: &Context, panel: PanelId, target: &str) {
    let click = LocalPictureClick(panel, target.to_owned(), ViewportId::ROOT);
    ctx.data_mut(|data| data.insert_temp(local_click_id(), Some(click)));
}

fn names_file(target: &str) -> bool {
    target.starts_with('/') || target.starts_with("~/") || is_file_url(target)
}

/// The path that a click on `target` opens in the local picture preview, or `None` when the click goes on to the
/// click gate. A path that starts with `/` (not `//`) or `~/` stays as it is. A relative path joins the absolute
/// working directory of the panel, with `.` and `..` folded from the text alone: the UI thread does no file I/O.
/// Without a working directory, or with one that is not UTF-8, a relative path goes on to the click gate.
fn local_picture_target<'a>(target: &'a str, working_directory: Option<&Path>) -> Option<Cow<'a, str>> {
    if !has_picture_file_name(target) {
        return None;
    }
    if target.starts_with('/') {
        return (!target.starts_with("//")).then_some(Cow::Borrowed(target));
    }
    if target.starts_with("~/") {
        return Some(Cow::Borrowed(target));
    }
    if target.starts_with('~') || uri_scheme(target).is_some() {
        return None;
    }
    let directory = working_directory.filter(|directory| directory.is_absolute())?;
    let resolved = horizon_core::lexical_folder_identity(&directory.join(target));
    resolved.into_os_string().into_string().ok().map(Cow::Owned)
}

fn has_picture_file_name(target: &str) -> bool {
    let Some(file_name) = target.rsplit('/').next() else {
        return false;
    };
    let Some((stem, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty() && !ext.is_empty() && is_supported_image_extension(ext)
}

fn click_id() -> egui::Id {
    egui::Id::unique("terminal_home_file_click")
}

fn local_click_id() -> egui::Id {
    egui::Id::unique("terminal_local_picture_click")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use horizon_core::{PanelContent, PanelKind, PanelOptions, WorkspaceId};

    use super::*;

    fn terminal_panel(kind: PanelKind, mirror: bool) -> Panel {
        let terminal = if mirror {
            Terminal::spawn_synced_mirror(8, 80, 100).0
        } else {
            Terminal::new_static(8, 80, 100, false, &[], false)
        };
        Panel::from_content(PanelId(7), WorkspaceId(1), kind, PanelContent::Terminal(terminal))
    }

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
    fn a_click_on_the_row_that_proves_a_clear_does_nothing() {
        let _guard = OpenTargetCaptureGuard::start();
        let ctx = Context::default();
        let mark = "horizon-clear:0f0e0d0c-0b0a-4908-8706-050403020100";
        let mut local = terminal_panel(PanelKind::Claude, false);
        local.launch_cwd = Some(PathBuf::from("/work"));

        for panel in [&local, &terminal_panel(PanelKind::Claude, true)] {
            assert!(!target_is_clickable(panel, mark), "no hand and no underline");
            open_terminal_target(&ctx, panel, mark);
            assert!(OpenTargetCaptureGuard::take().is_empty());
            assert!(take_home_file_click(&ctx).is_none());
            assert!(take_local_picture_click(&ctx).is_none());
            assert!(ctx.data(|data| data.get_temp::<Option<PairingClick>>(pairing_click_id()).is_none()));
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

    #[test]
    fn local_picture_click_accepts_supported_picture_paths() {
        let _guard = OpenTargetCaptureGuard::start();
        let ctx = Context::default();
        let shell = terminal_panel(PanelKind::Shell, false);

        for target in [
            "/tmp/a.png",
            "/tmp/a.jpg",
            "/tmp/a.jpeg",
            "/tmp/a.gif",
            "/tmp/a.webp",
            "/tmp/a.bmp",
            "/tmp/PHOTO.PNG",
            "~/shots/chart.JPG",
        ] {
            open_terminal_target(&ctx, &shell, target);
            assert!(has_local_picture_click(&ctx), "{target}");
            assert_eq!(
                take_local_picture_click(&ctx),
                Some((PanelId(7), target.to_owned(), ViewportId::ROOT)),
                "{target}"
            );
            assert!(take_local_picture_click(&ctx).is_none(), "{target}");
            assert!(take_home_file_click(&ctx).is_none(), "{target}");
            assert!(OpenTargetCaptureGuard::take().is_empty(), "{target}");
        }
    }

    #[test]
    fn local_picture_click_leaves_non_picture_and_non_local_targets_unchanged() {
        let _guard = OpenTargetCaptureGuard::start();
        let ctx = Context::default();
        let shell = terminal_panel(PanelKind::Shell, false);

        for target in [
            "file:///a.png",
            "https://x/a.png",
            "/a.txt",
            "/a.png.txt",
            "/a",
            "/tmp/.png",
            "//host/share/a.png",
        ] {
            open_terminal_target(&ctx, &shell, target);
            assert!(take_local_picture_click(&ctx).is_none(), "{target}");
            assert!(take_home_file_click(&ctx).is_none(), "{target}");
            assert_eq!(OpenTargetCaptureGuard::take(), vec![target.to_owned()], "{target}");
        }

        // Without a working directory a relative name has no local path, and the click gate refuses it.
        open_terminal_target(&ctx, &shell, "a.png");
        assert!(take_local_picture_click(&ctx).is_none());
        assert!(take_home_file_click(&ctx).is_none());
        assert!(OpenTargetCaptureGuard::take().is_empty());

        let mut remote_shell = terminal_panel(PanelKind::Shell, false);
        remote_shell.ssh_connection = Some(horizon_core::SshConnection::default());
        // Only the machine name makes this panel remote: its kind is a shell and it has no SSH connection.
        let machine_shell = Panel::spawn_waiting(
            PanelId(7),
            WorkspaceId(1),
            PanelOptions {
                kind: PanelKind::Shell,
                machine: Some("gpu-box".to_owned()),
                ..PanelOptions::default()
            },
        )
        .expect("waiting panel on a machine");
        assert_eq!(machine_shell.kind, PanelKind::Shell);
        assert!(machine_shell.ssh_connection.is_none());
        assert_eq!(machine_shell.machine(), Some("gpu-box"));
        for (remote, target) in [
            (&terminal_panel(PanelKind::Ssh, false), "/tmp/a.png"),
            (&terminal_panel(PanelKind::Ssh, false), "~/a.png"),
            (&remote_shell, "/tmp/a.png"),
            (&machine_shell, "/tmp/a.png"),
            (&machine_shell, "~/a.png"),
        ] {
            assert!(!shows_this_computer(remote), "{target}");
            open_terminal_target(&ctx, remote, target);
            assert!(take_local_picture_click(&ctx).is_none(), "{target}");
            assert!(take_home_file_click(&ctx).is_none(), "{target}");
            assert_eq!(OpenTargetCaptureGuard::take(), vec![target.to_owned()], "{target}");
        }

        let mirror = terminal_panel(PanelKind::Shell, true);
        open_terminal_target(&ctx, &mirror, "/tmp/a.png");
        assert!(take_local_picture_click(&ctx).is_none());
        assert!(OpenTargetCaptureGuard::take().is_empty());
        assert_eq!(
            take_home_file_click(&ctx),
            Some((PanelId(7), "/tmp/a.png".to_owned(), ViewportId::ROOT))
        );
    }

    #[test]
    fn local_picture_click_resolves_relative_paths_against_the_working_directory() {
        let _guard = OpenTargetCaptureGuard::start();
        let ctx = Context::default();
        let mut shell = terminal_panel(PanelKind::Shell, false);
        shell.launch_cwd = Some(PathBuf::from("/work/sub"));

        for (target, expected) in [
            ("shot.png", "/work/sub/shot.png"),
            ("./shot.png", "/work/sub/shot.png"),
            ("../shot.png", "/work/shot.png"),
            ("img/./a/../shot.PNG", "/work/sub/img/shot.PNG"),
            ("../../../../shot.jpg", "/shot.jpg"),
            ("/tmp/a.png", "/tmp/a.png"),
            ("~/a.png", "~/a.png"),
        ] {
            open_terminal_target(&ctx, &shell, target);
            assert_eq!(
                take_local_picture_click(&ctx),
                Some((PanelId(7), expected.to_owned(), ViewportId::ROOT)),
                "{target}"
            );
            assert!(take_home_file_click(&ctx).is_none(), "{target}");
            assert!(OpenTargetCaptureGuard::take().is_empty(), "{target}");
        }

        // A relative path that is not a picture keeps the click gate, which joins the working directory.
        for target in ["notes.txt", "./notes", "~user/a.png", "img/"] {
            open_terminal_target(&ctx, &shell, target);
            assert!(take_local_picture_click(&ctx).is_none(), "{target}");
            assert_eq!(OpenTargetCaptureGuard::take(), vec![target.to_owned()], "{target}");
        }
        // A target with a URI scheme is not a relative path.
        open_terminal_target(&ctx, &shell, "data:a.png");
        assert!(take_local_picture_click(&ctx).is_none());
        assert!(OpenTargetCaptureGuard::take().is_empty());
    }

    #[test]
    fn local_picture_target_keeps_the_click_gate_without_a_usable_working_directory() {
        assert_eq!(local_picture_target("shot.png", None), None);
        assert_eq!(local_picture_target("../shot.png", None), None);
        assert_eq!(local_picture_target("shot.png", Some(Path::new("work"))), None);
        assert_eq!(
            local_picture_target("/tmp/a.png", None),
            Some(Cow::Borrowed("/tmp/a.png"))
        );
        assert_eq!(local_picture_target("~/a.png", None), Some(Cow::Borrowed("~/a.png")));
        assert_eq!(local_picture_target("notes.txt", Some(Path::new("/work"))), None);
        assert_eq!(local_picture_target("//host/a.png", Some(Path::new("/work"))), None);
        assert_eq!(local_picture_target("C:/a.png", Some(Path::new("/work"))), None);
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let not_utf8 = Path::new(std::ffi::OsStr::from_bytes(b"/work/\xff"));
            assert_eq!(local_picture_target("shot.png", Some(not_utf8)), None);
            assert_eq!(
                local_picture_target("/tmp/a.png", Some(not_utf8)),
                Some(Cow::Borrowed("/tmp/a.png"))
            );
        }
    }

    #[test]
    fn local_picture_click_keeps_the_click_gate_for_a_relative_path_on_a_remote_panel() {
        let _guard = OpenTargetCaptureGuard::start();
        let ctx = Context::default();
        let mut ssh = terminal_panel(PanelKind::Ssh, false);
        ssh.launch_cwd = Some(PathBuf::from("/work"));
        open_terminal_target(&ctx, &ssh, "shot.png");
        assert!(take_local_picture_click(&ctx).is_none());
        assert!(take_home_file_click(&ctx).is_none());
    }
}
