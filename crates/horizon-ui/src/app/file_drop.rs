use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use egui::{Context, Pos2, Rect};
use horizon_core::{PanelId, PanelKind, WorkspaceId};

use crate::clipboard_image::PasteDestination;
use crate::input;
use crate::pasted_path_check::{PastedPathSubmission, PastedTextKind};

mod browser;
mod native_cursor;

use super::HorizonApp;
use super::sync::OriginalPastedPath;

/// Maximum trailing keyboard events buffered for one panel while an off-UI
/// pasted-path file check runs (bounded by the 250 ms check deadline).
const MAX_DEFERRED_PASTE_INPUT_EVENTS: usize = 64;

#[derive(Clone, Copy)]
enum FileDropScope {
    Root,
    Workspace(WorkspaceId),
}

#[derive(Clone, Copy)]
struct FileDropView {
    fullscreen_panel: Option<PanelId>,
    scope: FileDropScope,
}

#[derive(Clone, Copy)]
struct TerminalDropRects<'a> {
    panels: &'a HashMap<PanelId, Rect>,
    terminal_bodies: &'a HashMap<PanelId, Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerminalDropHit {
    Ignore,
    Panel,
    Body,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerminalDropTarget {
    Explicit(PanelId),
    Fallback(PanelId),
}

impl TerminalDropTarget {
    const fn panel_id(self) -> PanelId {
        match self {
            Self::Explicit(panel_id) | Self::Fallback(panel_id) => panel_id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FileDropHighlight {
    Panel(PanelId),
    Browser(PanelId),
}

impl HorizonApp {
    pub(super) fn reset_native_file_input(&mut self) {
        #[cfg(target_os = "linux")]
        self.observed_keyboard_inputs.reset_native_session();
        self.file_drop_highlight = None;
        self.file_hover_positions.clear();
    }

    pub(super) fn clear_file_drop_state(&mut self, ctx: &Context) {
        #[cfg(target_os = "linux")]
        if self.browser_file_chooser_open() && self.observed_keyboard_inputs.is_wayland_backend() {
            super::browser_file_chooser::resolve_native_picker_drops(ctx, &self.observed_keyboard_inputs);
        }
        #[cfg(target_os = "linux")]
        self.observed_keyboard_inputs
            .discard_native_drop_positions(&ctx.input(|input| input.raw.dropped_files.clone()));
        self.file_drop_highlight = None;
        self.file_hover_positions.remove(&ctx.viewport_id());
    }

    pub(super) fn handle_root_file_drop(&mut self, ctx: &Context) {
        let fullscreen_panel = self
            .fullscreen_panel
            .filter(|panel_id| self.panel_is_in_root_viewport(*panel_id));
        self.handle_file_drop_for_viewport(ctx, fullscreen_panel, FileDropScope::Root);
    }

    pub(super) fn handle_workspace_file_drop(&mut self, ctx: &Context, workspace_id: WorkspaceId, _canvas_rect: Rect) {
        let fullscreen_panel = self
            .fullscreen_panel
            .filter(|panel_id| self.panel_is_in_workspace(*panel_id, workspace_id));
        self.handle_file_drop_for_viewport(ctx, fullscreen_panel, FileDropScope::Workspace(workspace_id));
    }

    #[cfg(target_os = "linux")]
    fn take_wayland_drops(
        &self,
        ctx: &Context,
        viewport_id: egui::ViewportId,
        dropped: Vec<egui::DroppedFileHandle>,
    ) -> (Vec<(Vec<egui::DroppedFileHandle>, Pos2)>, Vec<egui::DroppedFileHandle>) {
        if dropped.is_empty() || !self.observed_keyboard_inputs.is_wayland_backend() {
            return (Vec::new(), dropped);
        }
        let batches = self
            .observed_keyboard_inputs
            .take_native_drop_batches(viewport_id, &dropped)
            .into_iter()
            .map(|(files, position)| (files, native_drop_position_points(ctx, position)))
            .collect();
        let mut remaining = dropped;
        remaining.retain(|file| !crate::input::ObservedKeyboardInputs::is_native_drop_token(file.path()));
        (batches, remaining)
    }

    fn handle_file_drop_for_viewport(
        &mut self,
        ctx: &Context,
        fullscreen_panel: Option<PanelId>,
        scope: FileDropScope,
    ) {
        let viewport_id = ctx.viewport_id();
        let (hovered, dropped, pointer_pos, frame_has_pointer_move) = ctx.input(|input| {
            (
                !input.raw.hovered_files.is_empty(),
                input.raw.dropped_files.clone(),
                input.pointer.hover_pos().or(input.pointer.latest_pos()),
                input
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::PointerMoved(_))),
            )
        });

        let view = FileDropView {
            fullscreen_panel,
            scope,
        };
        #[cfg(target_os = "linux")]
        let dropped = {
            let (batches, remaining) = self.take_wayland_drops(ctx, viewport_id, dropped);
            let handled_wayland = !batches.is_empty();
            for (files, position) in batches {
                self.handle_completed_file_drop(ctx, view, Some(position), &files);
            }
            if handled_wayland && remaining.is_empty() {
                self.clear_file_drop_state(ctx);
                return;
            }
            remaining
        };

        // Only query the native cursor during an active drag when the frame
        // did not already receive a fresh viewport-local PointerMoved event;
        // on Linux this opens an X11 connection each call, and on macOS/X11
        // querying the OS cursor would otherwise override a fresh frame event.
        let native_pointer_pos = if (hovered || !dropped.is_empty()) && !frame_has_pointer_move {
            native_file_drop_position(ctx)
        } else {
            None
        };
        let hover_pos = native_pointer_pos.or(pointer_pos);

        if hovered && let Some(pos) = hover_pos {
            self.file_hover_positions.insert(viewport_id, pos);
        }

        self.file_drop_highlight = if hovered {
            self.compute_file_drop_highlight(hover_pos, fullscreen_panel, scope)
        } else {
            None
        };

        if dropped.is_empty() {
            return;
        }

        let screen_pos = native_pointer_pos
            .or_else(|| self.file_hover_positions.remove(&viewport_id))
            .or(pointer_pos);
        self.handle_completed_file_drop(ctx, view, screen_pos, &dropped);
    }

    fn handle_completed_file_drop(
        &mut self,
        ctx: &Context,
        view: FileDropView,
        screen_pos: Option<Pos2>,
        dropped: &[egui::DroppedFileHandle],
    ) {
        let FileDropView {
            fullscreen_panel,
            scope,
        } = view;
        if self.handle_browser_file_drop(ctx, fullscreen_panel, screen_pos, scope, dropped) {
            return;
        }

        if let Some(target) = self.terminal_drop_target(fullscreen_panel, screen_pos, scope, true) {
            if self.deliver_files_to_conversation_composer(ctx, target.panel_id(), dropped, true) {
                return;
            }
            self.deliver_files_to_terminal(target.panel_id(), dropped, ctx.viewport_id(), true);
        }
    }

    /// Give files to the program in a terminal panel. A local panel gets the local paths. A panel on another host
    /// gets the files first, because a local path names nothing there: a mirrored home panel through Device Sync,
    /// an SSH panel through its upload flow.
    pub(super) fn deliver_files_to_terminal(
        &mut self,
        panel_id: PanelId,
        files: &[egui::DroppedFileHandle],
        viewport_id: egui::ViewportId,
        focus: bool,
    ) {
        self.deliver_files_to_terminal_with_origin(panel_id, files, viewport_id, focus, None);
    }

    pub(super) fn deliver_files_to_terminal_with_origin(
        &mut self,
        panel_id: PanelId,
        files: &[egui::DroppedFileHandle],
        viewport_id: egui::ViewportId,
        focus: bool,
        original_paste: Option<OriginalPastedPath>,
    ) {
        if !self.maybe_start_mirror_file_upload_with_origin(panel_id, files, focus, original_paste)
            && !self.maybe_start_ssh_file_drop(panel_id, files, viewport_id)
        {
            self.paste_dropped_paths_into_terminal(panel_id, files, focus);
        }
    }

    /// Whether a local filesystem path pasted as text is wrong for `panel_id`
    /// and should be checked as local files for remote upload.
    /// Only a panel that mirrors a home routes pasted path text to the upload: its card can still type the
    /// original text. An SSH panel keeps pasted text unchanged, because a path there is often a remote path.
    pub(in crate::app) fn panel_routes_pasted_local_paths(&self, panel_id: PanelId) -> bool {
        self.sync.is_mirror_panel(panel_id)
    }

    /// Routes pasted text on remote panels through the off-UI-thread regular
    /// file checker when it parses as local path candidates; otherwise pastes
    /// the text immediately in the same frame.
    pub(super) fn route_or_paste_text(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        viewport_id: egui::ViewportId,
        kind: PastedTextKind,
        text: &str,
    ) {
        if self.sync.is_mirror_input_blocked(panel_id) {
            self.sync.show_view_and_approve_notice();
            return;
        }
        if self.panel_routes_pasted_local_paths(panel_id)
            && let Some(candidates) = horizon_core::parse_pasted_paths(text)
            && self
                .pasted_path_checker
                .submit(
                    ctx,
                    PastedPathSubmission {
                        panel_id,
                        viewport_id,
                        kind,
                        original_text: text.to_owned(),
                        candidates,
                        allow_any: self.panel_upload_allows_any(),
                    },
                )
                .is_ok()
        {
            return;
        }
        self.paste_text_with_kind(panel_id, kind, text);
    }

    /// Writes pasted text into `panel_id` using the exact semantics of `kind`.
    pub(in crate::app) fn paste_text_with_kind(&mut self, panel_id: PanelId, kind: PastedTextKind, text: &str) -> bool {
        let pasted = match kind {
            #[cfg(any(target_os = "linux", test))]
            PastedTextKind::NativeText => self.paste_native_text_into_terminal(panel_id, text, false),
            PastedTextKind::PrimarySelection => {
                if self.sync.is_mirror_input_blocked(panel_id) {
                    self.sync.show_view_and_approve_notice();
                    return false;
                }
                let Some(panel) = self.board.panel_mut(panel_id) else {
                    return false;
                };
                if panel.cloud_wait().is_some() {
                    return false;
                }
                let Some(terminal) = panel.terminal_mut() else {
                    return false;
                };
                let bytes = input::paste_bytes(text, terminal.mode(), true);
                terminal.write_terminal_input(&bytes);
                true
            }
            PastedTextKind::TerminalEventPaste => {
                if self.sync.is_mirror_input_blocked(panel_id) {
                    self.sync.show_view_and_approve_notice();
                    return false;
                }
                let Some(panel) = self.board.panel_mut(panel_id) else {
                    return false;
                };
                let Some(terminal) = panel.terminal_mut() else {
                    return false;
                };
                terminal.clear_selection();
                terminal.reset_mirror_predictor();
                let bytes = input::paste_bytes(text, terminal.mode(), true);
                terminal.write_terminal_input(&bytes);
                true
            }
        };
        if pasted && let Some(scroll_state) = self.panel_render_caches.terminal_scroll_state.get_mut(&panel_id) {
            scroll_state.arm_external_input();
        }
        pasted
    }

    /// Polls completed or timed-out pasted-path checks and delivers either the
    /// checked files or the original pasted text.
    pub(super) fn apply_pasted_path_checks(&mut self, ctx: &Context) {
        self.apply_pasted_path_checks_at(ctx, Instant::now());
    }

    pub(in crate::app) fn apply_pasted_path_checks_at(&mut self, ctx: &Context, now: Instant) {
        for checked in self.pasted_path_checker.poll(ctx, now) {
            if let Some(paths) = checked.files {
                if self.sync.is_mirror_input_blocked(checked.panel_id) {
                    self.sync.show_view_and_approve_notice();
                    continue;
                }
                let files: Vec<egui::DroppedFileHandle> = paths
                    .into_iter()
                    .map(|path| std::sync::Arc::new(ClipboardFile(path)) as egui::DroppedFileHandle)
                    .collect();
                if self.deliver_files_to_conversation_composer(ctx, checked.panel_id, &files, false) {
                    continue;
                }
                self.deliver_files_to_terminal_with_origin(
                    checked.panel_id,
                    &files,
                    checked.viewport_id,
                    false,
                    Some(OriginalPastedPath {
                        text: checked.original_text,
                        kind: checked.kind,
                    }),
                );
            } else {
                self.paste_text_with_kind(checked.panel_id, checked.kind, &checked.original_text);
            }
        }
    }

    /// Buffers keyboard events for `panel_id` while a pasted-path check is in
    /// flight so later keys cannot overtake the paste, and drains them once the
    /// check settles. Returns `None` on the common path when no buffering is
    /// active so callers can borrow `self.terminal_keyboard_events` directly.
    pub(super) fn take_panel_keyboard_events(
        &mut self,
        panel_id: PanelId,
        is_focused: bool,
        interactive: bool,
    ) -> Option<Vec<input::TerminalInputEvent>> {
        if self.pasted_path_checker.has_pending_for(panel_id) {
            if is_focused && interactive && !self.terminal_keyboard_events.is_empty() {
                self.push_deferred_paste_input(panel_id, &self.terminal_keyboard_events.clone());
            }
            return Some(Vec::new());
        }
        let mut deferred = self.deferred_paste_input.remove(&panel_id)?;
        if is_focused && interactive {
            deferred.extend(self.terminal_keyboard_events.iter().cloned());
        }
        Some(deferred)
    }

    /// Handles a pasted-path candidate captured by the terminal widget's
    /// `Event::Paste` branch.
    pub(super) fn finish_terminal_pasted_path_out(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        out: crate::terminal_widget::PastedPathOut,
    ) {
        let Some(pasted) = out.pasted else {
            return;
        };
        let submitted = self.pasted_path_checker.submit(
            ctx,
            PastedPathSubmission {
                panel_id,
                viewport_id: ctx.viewport_id(),
                kind: PastedTextKind::TerminalEventPaste,
                original_text: pasted.text,
                candidates: pasted.candidates,
                allow_any: self.panel_upload_allows_any(),
            },
        );
        match submitted {
            Ok(()) => {
                if !out.deferred_events.is_empty() {
                    self.push_deferred_paste_input(panel_id, &out.deferred_events);
                }
            }
            Err(original_text) => {
                self.paste_text_with_kind(panel_id, PastedTextKind::TerminalEventPaste, &original_text);
                if !out.deferred_events.is_empty() {
                    self.push_deferred_paste_input(panel_id, &out.deferred_events);
                    ctx.request_repaint();
                }
            }
        }
    }

    fn push_deferred_paste_input(&mut self, panel_id: PanelId, events: &[input::TerminalInputEvent]) {
        let queue = self.deferred_paste_input.entry(panel_id).or_default();
        let remaining = MAX_DEFERRED_PASTE_INPUT_EVENTS.saturating_sub(queue.len());
        queue.extend(events.iter().take(remaining).cloned());
    }

    fn panel_is_in_root_viewport(&self, panel_id: PanelId) -> bool {
        self.board
            .panel(panel_id)
            .is_some_and(|panel| !self.workspace_is_detached(panel.workspace_id))
    }

    fn panel_is_in_workspace(&self, panel_id: PanelId, workspace_id: WorkspaceId) -> bool {
        self.board
            .panel(panel_id)
            .is_some_and(|panel| panel.workspace_id == workspace_id)
    }

    fn panel_is_in_scope(&self, panel_id: PanelId, scope: FileDropScope) -> bool {
        match scope {
            FileDropScope::Root => self.panel_is_in_root_viewport(panel_id),
            FileDropScope::Workspace(workspace_id) => self.panel_is_in_workspace(panel_id, workspace_id),
        }
    }

    fn terminal_drop_target(
        &self,
        fullscreen_panel: Option<PanelId>,
        screen_pos: Option<Pos2>,
        scope: FileDropScope,
        allow_fallback: bool,
    ) -> Option<TerminalDropTarget> {
        let focused_terminal = self
            .board
            .focused
            .filter(|panel_id| !matches!(self.panel_drop_hit(*panel_id, scope), TerminalDropHit::Ignore));

        select_terminal_drop_target(
            fullscreen_panel,
            screen_pos,
            focused_terminal,
            &self.panel_screen_order,
            TerminalDropRects {
                panels: &self.panel_screen_rects,
                terminal_bodies: &self.terminal_body_screen_rects,
            },
            allow_fallback,
            |panel_id| self.panel_drop_hit(panel_id, scope),
        )
    }

    fn panel_drop_hit(&self, panel_id: PanelId, scope: FileDropScope) -> TerminalDropHit {
        if !self.panel_is_in_scope(panel_id, scope) {
            return TerminalDropHit::Ignore;
        }

        match self.board.panel(panel_id) {
            Some(panel) if panel.kind == PanelKind::Ssh => TerminalDropHit::Panel,
            Some(panel) if panel.terminal().is_some() => TerminalDropHit::Body,
            _ => TerminalDropHit::Ignore,
        }
    }

    fn compute_file_drop_highlight(
        &self,
        hover_pos: Option<Pos2>,
        fullscreen_panel: Option<PanelId>,
        scope: FileDropScope,
    ) -> Option<FileDropHighlight> {
        let hover_pos = hover_pos?;
        if let Some(panel) = self.browser_drop_panel(fullscreen_panel, Some(hover_pos), scope) {
            return self
                .browser_drop_allowed(panel, hover_pos)
                .then_some(FileDropHighlight::Browser(panel));
        }

        // Fullscreen: only highlight if it is a droppable panel.
        if let Some(panel_id) = fullscreen_panel {
            return match self.panel_drop_hit(panel_id, scope) {
                TerminalDropHit::Panel | TerminalDropHit::Body => Some(FileDropHighlight::Panel(panel_id)),
                TerminalDropHit::Ignore => None,
            };
        }

        // Find topmost panel under cursor.
        let hovered_panel = self
            .panel_screen_order
            .iter()
            .rev()
            .copied()
            .find(|id| self.panel_screen_rects.get(id).is_some_and(|r| r.contains(hover_pos)));

        if let Some(panel_id) = hovered_panel {
            match self.panel_drop_hit(panel_id, scope) {
                TerminalDropHit::Panel | TerminalDropHit::Body => return Some(FileDropHighlight::Panel(panel_id)),
                TerminalDropHit::Ignore => {}
            }
        }

        None
    }

    fn paste_dropped_paths_into_terminal(
        &mut self,
        panel_id: PanelId,
        dropped: &[egui::DroppedFileHandle],
        focus: bool,
    ) -> bool {
        let Some(payload) = format_dropped_paths_for_terminal(dropped) else {
            return false;
        };

        let pasted = self.paste_native_text_into_terminal(panel_id, &payload, focus);
        if pasted && let Some(panel) = self.board.panel_mut(panel_id) {
            for file in dropped {
                panel.record_attached_file(file.path().to_path_buf());
            }
        }
        pasted
    }

    pub(super) fn paste_native_text_into_terminal(&mut self, panel_id: PanelId, payload: &str, focus: bool) -> bool {
        if self.sync.is_mirror_input_blocked(panel_id) {
            self.sync.show_view_and_approve_notice();
            return false;
        }
        let did_paste = {
            let Some(panel) = self.board.panel_mut(panel_id) else {
                return false;
            };
            let Some(terminal) = panel.terminal_mut() else {
                return false;
            };

            terminal.clear_selection();
            let bytes = input::paste_bytes(payload, terminal.mode(), true);
            terminal.write_terminal_input(&bytes);
            true
        };

        if did_paste && focus {
            self.board.focus(panel_id);
        }

        did_paste
    }

    /// Paste the path of every clipboard image whose private file is ready.
    ///
    /// The path is what the program in the shell can use; Horizon does not send
    /// image bytes to a terminal stream that cannot carry them. A remote panel
    /// gets the file first, because a local path names nothing on its host.
    pub(super) fn apply_clipboard_image_pastes(&mut self, ctx: &Context) {
        for paste in self.clipboard_images.take_finished() {
            let viewport = match paste.destination {
                PasteDestination::Draft(seq) => {
                    if let Some(field) = self.panel_render_caches.conversation_composers.get_mut(&paste.panel) {
                        self.composer_attachments
                            .picture_written(ctx, field, paste.panel, seq, paste.path);
                    }
                    continue;
                }
                PasteDestination::Terminal(viewport) => viewport,
            };
            let Some(path) = paste.path else { continue };
            if self.deliver_clipboard_image_to_conversation_composer(ctx, paste.panel, path.clone()) {
                continue;
            }
            let files = [std::sync::Arc::new(ClipboardFile(path)) as egui::DroppedFileHandle];
            self.deliver_files_to_terminal(paste.panel, &files, viewport, false);
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn handle_native_image_pastes(&mut self, ctx: &Context) {
        for paste in self.observed_keyboard_inputs.take_native_paste_frame(ctx) {
            if paste.draft {
                if !self.panel_accepts_conversation_composer_drops(paste.panel) {
                    continue;
                }
                if self.sync.is_mirror_input_blocked(paste.panel) {
                    self.sync.show_view_and_approve_notice();
                    continue;
                }
                let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&paste.panel) else {
                    continue;
                };
                if composer.wants_terminal_keys() {
                    continue;
                }
                composer.received_native_paste = true;
                if let Some(text) = paste.text {
                    composer.paste_native_text(ctx, &text);
                    continue;
                }
            } else if let Some(text) = paste.text {
                self.route_or_paste_text(ctx, paste.panel, paste.viewport, PastedTextKind::NativeText, &text);
                continue;
            }
            let files: Vec<egui::DroppedFileHandle> = paste
                .paths
                .into_iter()
                .map(|path| std::sync::Arc::new(ClipboardFile(path)) as egui::DroppedFileHandle)
                .collect();
            if self.deliver_files_to_conversation_composer(ctx, paste.panel, &files, false) || paste.draft {
                continue;
            }
            self.deliver_files_to_terminal(paste.panel, &files, paste.viewport, false);
        }
    }
}

#[cfg(target_os = "linux")]
fn native_drop_position_points(ctx: &Context, [x, y]: [f64; 2]) -> Pos2 {
    let scale = ctx.input(|input| input.viewport().native_pixels_per_point.unwrap_or(1.0));
    let factor = scale / ctx.pixels_per_point();
    // Convert Wayland logical coordinates to this viewport's egui points.
    #[allow(clippy::cast_possible_truncation)]
    egui::pos2(x as f32 * factor, y as f32 * factor)
}

fn select_terminal_drop_target(
    fullscreen_panel: Option<PanelId>,
    screen_pos: Option<Pos2>,
    focused_terminal: Option<PanelId>,
    panel_screen_order: &[PanelId],
    rects: TerminalDropRects<'_>,
    allow_fallback: bool,
    mut panel_drop_hit: impl FnMut(PanelId) -> TerminalDropHit,
) -> Option<TerminalDropTarget> {
    if let Some(panel_id) = fullscreen_panel {
        return (!matches!(panel_drop_hit(panel_id), TerminalDropHit::Ignore))
            .then_some(TerminalDropTarget::Explicit(panel_id));
    }

    if let Some(screen_pos) = screen_pos {
        let hovered_panel = panel_screen_order
            .iter()
            .rev()
            .copied()
            .find(|panel_id| rects.panels.get(panel_id).is_some_and(|rect| rect.contains(screen_pos)));

        let panel_id = hovered_panel?;
        match panel_drop_hit(panel_id) {
            TerminalDropHit::Ignore => return None,
            TerminalDropHit::Panel => return Some(TerminalDropTarget::Explicit(panel_id)),
            TerminalDropHit::Body => {}
        }

        let body_hit = rects
            .terminal_bodies
            .get(&panel_id)
            .is_some_and(|rect| rect.contains(screen_pos));
        if body_hit {
            return Some(TerminalDropTarget::Explicit(panel_id));
        }
        if allow_fallback {
            return Some(TerminalDropTarget::Fallback(panel_id));
        }

        return None;
    }

    if !allow_fallback {
        return None;
    }

    if let Some(panel_id) = focused_terminal
        && !matches!(panel_drop_hit(panel_id), TerminalDropHit::Ignore)
    {
        return Some(TerminalDropTarget::Fallback(panel_id));
    }

    panel_screen_order
        .iter()
        .rev()
        .copied()
        .find(|panel_id| !matches!(panel_drop_hit(*panel_id), TerminalDropHit::Ignore))
        .map(TerminalDropTarget::Fallback)
}

fn format_dropped_paths_for_terminal(dropped: &[egui::DroppedFileHandle]) -> Option<String> {
    let mut formatted = Vec::new();

    for path in dropped.iter().map(|file| file.path()) {
        formatted.push(format_path_for_terminal(path));
    }

    if formatted.is_empty() {
        return None;
    }

    let mut payload = formatted.join(" ");
    payload.push(' ');
    Some(payload)
}

fn format_path_for_terminal(path: &Path) -> String {
    let path = path.to_string_lossy();
    format_posix_path(&path)
}

pub(super) fn format_posix_path(path: &str) -> String {
    if !path_needs_posix_quotes(path) {
        return path.to_string();
    }

    format!("'{}'", path.replace('\'', "'\"'\"'"))
}

fn path_needs_posix_quotes(path: &str) -> bool {
    path.is_empty()
        || path
            .chars()
            .any(|ch| !matches!(ch, 'A'..='Z' | 'a'..='z' | '0'..='9' | '/' | '.' | '_' | '-'))
}

#[derive(Debug)]
struct ClipboardFile(std::path::PathBuf);

impl egui::DroppedFile for ClipboardFile {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|error| error.to_string())
    }
}

fn native_file_drop_position(ctx: &Context) -> Option<Pos2> {
    // XWayland's root coordinates do not describe a native Wayland surface.
    #[cfg(target_os = "linux")]
    if ctx
        .data(|data| data.get_temp::<bool>(egui::Id::unique("native_wayland_input")))
        .unwrap_or(false)
    {
        return None;
    }
    let inner_rect = ctx.input(|input| input.viewport().inner_rect)?;
    let global_pos = native_cursor_position()?;
    native_file_drop_local_pos(inner_rect, ctx.pixels_per_point(), global_pos)
}

fn native_file_drop_local_pos(inner_rect: Rect, pixels_per_point: f32, global_pos: Pos2) -> Option<Pos2> {
    if !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
        return None;
    }

    let global_pos = Pos2::new(global_pos.x / pixels_per_point, global_pos.y / pixels_per_point);
    let local_pos = global_pos - inner_rect.min.to_vec2();

    Rect::from_min_size(Pos2::ZERO, inner_rect.size())
        .contains(local_pos)
        .then_some(local_pos)
}

fn native_cursor_position() -> Option<Pos2> {
    use egui::emath::Numeric as _;

    let (x, y) = native_cursor::cursor_position()?;
    Some(Pos2::new(f32::from_f64(f64::from(x)), f32::from_f64(f64::from(y))))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use egui::{Pos2, Rect};
    use horizon_core::PanelId;

    use crate::app::test_support;

    use super::{
        TerminalDropHit, TerminalDropRects, TerminalDropTarget, format_dropped_paths_for_terminal,
        native_cursor_position, native_file_drop_local_pos, select_terminal_drop_target,
    };

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_unmatched_real_paths_survive_synthetic_token_rejection() {
        let (temp, ctx, app) = test_support::test_app_with_startup(horizon_core::StartupDecision::Ephemeral {
            runtime_state: Box::new(horizon_core::RuntimeState::default()),
        });
        let real = temp.path().join("ordinary.txt");
        let native = temp.path().join("native.txt");
        std::fs::write(&real, "ordinary fallback").unwrap();
        std::fs::write(&native, "native input").unwrap();
        let observed = app.observed_keyboard_inputs.clone();
        observed.set_wayland_backend(true);
        observed.native_window_seen(10);
        let token = observed
            .native_drop_position(10, [300.0, 200.0], vec![native.clone()])
            .unwrap();
        let dropped = vec![
            test_support::dropped_file("/.horizon-native-drop/999"),
            test_support::dropped_file(real.clone()),
            test_support::dropped_file(token),
        ];
        let (batches, remaining) = app.take_wayland_drops(&ctx, egui::ViewportId::ROOT, dropped);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].0.len(), 1);
        assert_eq!(batches[0].0[0].path(), native.as_path());
        assert_eq!(batches[0].1, Pos2::new(300.0, 200.0));
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].path(), real.as_path());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn concurrent_native_drops_in_one_raw_frame_keep_all_five_batches() {
        let (temp, ctx, app) = test_support::test_app_with_startup(horizon_core::StartupDecision::Ephemeral {
            runtime_state: Box::new(horizon_core::RuntimeState::default()),
        });
        let paths: Vec<_> = (0..5)
            .map(|index| temp.path().join(format!("file-{index}.txt")))
            .collect();
        for path in &paths {
            std::fs::write(path, "synthetic drop").expect("fixture");
        }
        let observed = app.observed_keyboard_inputs.clone();
        observed.set_wayland_backend(true);
        observed.native_window_seen(10);
        observed.native_focus(10, true);
        observed.native_recipient_publisher()(egui::ViewportId::ROOT, 1.0, None, false);
        let tokens: Vec<_> = paths
            .iter()
            .map(|path| {
                observed
                    .native_drop_position(10, [300.0, 200.0], vec![path.clone()])
                    .expect("admitted drop")
            })
            .map(test_support::dropped_file)
            .collect();
        let (batches, remaining) = app.take_wayland_drops(&ctx, egui::ViewportId::ROOT, tokens.clone());
        assert_eq!(batches.len(), 5);
        assert!(remaining.is_empty());
        assert!(
            observed
                .take_native_drop_batches(egui::ViewportId::ROOT, &tokens)
                .is_empty()
        );
    }

    #[test]
    fn formatting_keeps_safe_paths_unquoted() {
        let dropped = [test_support::dropped_file("/tmp/image.png")];

        let payload = format_dropped_paths_for_terminal(&dropped).expect("payload");

        assert_eq!(payload, "/tmp/image.png ");
    }

    #[test]
    fn formatting_shell_quotes_posix_paths_when_needed() {
        let dropped = [test_support::dropped_file("/tmp/hello world's.png")];

        let payload = format_dropped_paths_for_terminal(&dropped).expect("payload");

        assert_eq!(payload, "'/tmp/hello world'\"'\"'s.png' ");
    }

    fn hit_fn(ids: &[PanelId]) -> impl FnMut(PanelId) -> TerminalDropHit + '_ {
        move |panel_id| {
            if ids.contains(&panel_id) {
                TerminalDropHit::Body
            } else {
                TerminalDropHit::Ignore
            }
        }
    }

    #[test]
    fn target_selection_prefers_topmost_terminal_panel() {
        let bottom = PanelId(1);
        let middle = PanelId(2);
        let top = PanelId(3);
        let order = vec![bottom, middle, top];
        let rect = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(200.0, 200.0));
        let rects = HashMap::from([(bottom, rect), (middle, rect), (top, rect)]);
        let body_rects = HashMap::from([(middle, rect), (top, rect)]);

        let target = select_terminal_drop_target(
            None,
            Some(Pos2::new(50.0, 50.0)),
            None,
            &order,
            TerminalDropRects {
                panels: &rects,
                terminal_bodies: &body_rects,
            },
            true,
            hit_fn(&[middle, top]),
        );

        assert_eq!(target, Some(TerminalDropTarget::Explicit(top)));
    }

    #[test]
    fn target_selection_prefers_fullscreen_terminal_without_rects() {
        let fullscreen = PanelId(7);

        let target = select_terminal_drop_target(
            Some(fullscreen),
            None,
            None,
            &[],
            TerminalDropRects {
                panels: &HashMap::new(),
                terminal_bodies: &HashMap::new(),
            },
            true,
            hit_fn(&[fullscreen]),
        );

        assert_eq!(target, Some(TerminalDropTarget::Explicit(fullscreen)));
    }

    #[test]
    fn target_selection_ignores_stale_root_rects_for_non_terminal_fullscreen_panels() {
        let fullscreen = PanelId(9);
        let stale = PanelId(5);
        let order = vec![stale];
        let rects = HashMap::from([(stale, Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(200.0, 200.0)))]);

        let target = select_terminal_drop_target(
            Some(fullscreen),
            Some(Pos2::new(20.0, 20.0)),
            None,
            &order,
            TerminalDropRects {
                panels: &rects,
                terminal_bodies: &HashMap::new(),
            },
            true,
            hit_fn(&[stale]),
        );

        assert_eq!(target, None);
    }

    #[test]
    fn target_selection_falls_back_to_focused_terminal_when_drop_position_is_missing() {
        let focused = PanelId(4);
        let other = PanelId(5);
        let order = vec![other, focused];

        let target = select_terminal_drop_target(
            None,
            None,
            Some(focused),
            &order,
            TerminalDropRects {
                panels: &HashMap::new(),
                terminal_bodies: &HashMap::new(),
            },
            true,
            hit_fn(&[focused, other]),
        );

        assert_eq!(target, Some(TerminalDropTarget::Fallback(focused)));
    }

    #[test]
    fn target_selection_falls_back_to_topmost_terminal_when_no_position_or_focus_exists() {
        let bottom = PanelId(1);
        let top = PanelId(2);
        let order = vec![bottom, top];

        let target = select_terminal_drop_target(
            None,
            None,
            None,
            &order,
            TerminalDropRects {
                panels: &HashMap::new(),
                terminal_bodies: &HashMap::new(),
            },
            true,
            hit_fn(&[bottom, top]),
        );

        assert_eq!(target, Some(TerminalDropTarget::Fallback(top)));
    }

    #[test]
    fn target_selection_does_not_fall_back_when_drop_position_is_outside_terminals() {
        let focused = PanelId(4);
        let order = vec![focused];
        let rects = HashMap::from([(
            focused,
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(100.0, 100.0)),
        )]);

        let target = select_terminal_drop_target(
            None,
            Some(Pos2::new(180.0, 180.0)),
            Some(focused),
            &order,
            TerminalDropRects {
                panels: &rects,
                terminal_bodies: &rects,
            },
            true,
            hit_fn(&[focused]),
        );

        assert_eq!(target, None);
    }

    #[test]
    fn target_selection_does_not_pick_underlying_terminal_beneath_non_terminal_panel() {
        let terminal = PanelId(9);
        let editor = PanelId(10);
        let order = vec![terminal, editor];
        let rect = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(200.0, 200.0));
        let panel_rects = HashMap::from([(terminal, rect), (editor, rect)]);
        let body_rects = HashMap::from([(terminal, rect)]);

        let target = select_terminal_drop_target(
            None,
            Some(Pos2::new(80.0, 80.0)),
            Some(terminal),
            &order,
            TerminalDropRects {
                panels: &panel_rects,
                terminal_bodies: &body_rects,
            },
            true,
            hit_fn(&[terminal]),
        );

        assert_eq!(target, None);
    }

    #[test]
    fn target_selection_routes_non_editor_drops_on_terminal_chrome_to_the_panel() {
        let terminal = PanelId(10);
        let order = vec![terminal];
        let panel_rects = HashMap::from([(
            terminal,
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(200.0, 200.0)),
        )]);
        let body_rects = HashMap::from([(
            terminal,
            Rect::from_min_max(Pos2::new(20.0, 40.0), Pos2::new(180.0, 180.0)),
        )]);

        let target = select_terminal_drop_target(
            None,
            Some(Pos2::new(12.0, 12.0)),
            Some(terminal),
            &order,
            TerminalDropRects {
                panels: &panel_rects,
                terminal_bodies: &body_rects,
            },
            true,
            hit_fn(&[terminal]),
        );

        assert_eq!(target, Some(TerminalDropTarget::Fallback(terminal)));
    }

    #[test]
    fn target_selection_disables_terminal_fallback_for_editor_drops() {
        let terminal = PanelId(11);
        let order = vec![terminal];
        let panel_rects = HashMap::from([(
            terminal,
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(200.0, 200.0)),
        )]);
        let body_rects = HashMap::from([(
            terminal,
            Rect::from_min_max(Pos2::new(20.0, 40.0), Pos2::new(180.0, 180.0)),
        )]);

        let target = select_terminal_drop_target(
            None,
            None,
            Some(terminal),
            &order,
            TerminalDropRects {
                panels: &panel_rects,
                terminal_bodies: &body_rects,
            },
            false,
            hit_fn(&[terminal]),
        );

        assert_eq!(target, None);
    }

    #[test]
    fn target_selection_keeps_editor_drops_off_terminal_chrome() {
        let terminal = PanelId(11);
        let order = vec![terminal];
        let panel_rects = HashMap::from([(
            terminal,
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(200.0, 200.0)),
        )]);
        let body_rects = HashMap::from([(
            terminal,
            Rect::from_min_max(Pos2::new(20.0, 40.0), Pos2::new(180.0, 180.0)),
        )]);

        let target = select_terminal_drop_target(
            None,
            Some(Pos2::new(12.0, 12.0)),
            Some(terminal),
            &order,
            TerminalDropRects {
                panels: &panel_rects,
                terminal_bodies: &body_rects,
            },
            false,
            hit_fn(&[terminal]),
        );

        assert_eq!(target, None);
    }

    #[test]
    fn target_selection_keeps_explicit_terminal_body_hits_for_editor_drops() {
        let terminal = PanelId(12);
        let order = vec![terminal];
        let panel_rects = HashMap::from([(
            terminal,
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(200.0, 200.0)),
        )]);
        let body_rects = HashMap::from([(
            terminal,
            Rect::from_min_max(Pos2::new(20.0, 40.0), Pos2::new(180.0, 180.0)),
        )]);

        let target = select_terminal_drop_target(
            None,
            Some(Pos2::new(60.0, 80.0)),
            Some(terminal),
            &order,
            TerminalDropRects {
                panels: &panel_rects,
                terminal_bodies: &body_rects,
            },
            false,
            hit_fn(&[terminal]),
        );

        assert_eq!(target, Some(TerminalDropTarget::Explicit(terminal)));
    }

    #[test]
    fn target_selection_accepts_ssh_panel_hits_outside_terminal_body_for_editor_drops() {
        let ssh = PanelId(13);
        let order = vec![ssh];
        let panel_rects = HashMap::from([(ssh, Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(200.0, 200.0)))]);
        let body_rects = HashMap::from([(ssh, Rect::from_min_max(Pos2::new(20.0, 40.0), Pos2::new(180.0, 180.0)))]);

        let target = select_terminal_drop_target(
            None,
            Some(Pos2::new(12.0, 12.0)),
            Some(ssh),
            &order,
            TerminalDropRects {
                panels: &panel_rects,
                terminal_bodies: &body_rects,
            },
            false,
            |panel_id| {
                if panel_id == ssh {
                    TerminalDropHit::Panel
                } else {
                    TerminalDropHit::Ignore
                }
            },
        );

        assert_eq!(target, Some(TerminalDropTarget::Explicit(ssh)));
    }

    #[test]
    fn native_file_drop_position_converts_native_pixels_to_points() {
        let inner_rect = Rect::from_min_size(Pos2::new(100.0, 50.0), egui::vec2(200.0, 100.0));
        let local_pos = native_file_drop_local_pos(inner_rect, 2.0, Pos2::new(260.0, 140.0));

        assert_eq!(local_pos, Some(Pos2::new(30.0, 20.0)));
    }

    #[test]
    fn native_cursor_position_is_queryable_when_supported() {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if std::env::var_os("DISPLAY").is_none() {
            return;
        }

        let _ = native_cursor_position();
    }
}
