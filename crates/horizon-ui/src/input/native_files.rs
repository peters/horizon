//! Native file transfer routing and repaint state shared with the event loop.
use super::ObservedKeyboardInputs;
#[derive(Default)]
pub(super) struct NativeFileInputs {
    context: Option<egui::Context>,
    reset_worker: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    cancel_persistence: Option<std::sync::Arc<dyn Fn(u64) + Send + Sync>>,
    focused_surface: Option<u64>,
    draft_target: Option<horizon_core::PanelId>,
    wayland: bool,
    drops: std::collections::VecDeque<NativeDrop>,
    viewports: std::collections::HashMap<egui::ViewportId, u64>,
    windows: std::collections::HashMap<u64, (f64, Option<u64>)>,
    pending_drag_cancellations: std::collections::HashSet<u64>,
    pastes: Vec<NativePaste>,
    requests: std::collections::HashMap<u64, PasteRequest>,
    next_request: u64,
    next_drop: u64,
    transfer_files: std::sync::Arc<horizon_wayland::TransferFiles>,
    generation: u64,
}

pub(crate) struct NativePaste {
    pub panel: horizon_core::PanelId,
    pub viewport: egui::ViewportId,
    pub paths: Vec<std::path::PathBuf>,
    pub text: Option<String>,
    pub draft: bool,
}

const NATIVE_PASTE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

struct PasteRequest {
    panel: horizon_core::PanelId,
    viewport: egui::ViewportId,
    draft: bool,
    started: std::time::Instant,
}

struct NativeDrop {
    token: std::path::PathBuf,
    surface: u64,
    paths: Vec<std::path::PathBuf>,
    position: [f64; 2],
}

#[derive(Debug)]
struct NativeDroppedFile(std::path::PathBuf);
impl egui::DroppedFile for NativeDroppedFile {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|error| error.to_string())
    }
}

impl NativeFileInputs {
    fn set_draft_target(&mut self, target: Option<horizon_core::PanelId>) {
        if self.draft_target != target {
            // A switch and a return must not revive the first request.
            let keep_terminal = |panel| target != Some(panel);
            self.requests
                .retain(|_, request| !request.draft && keep_terminal(request.panel));
            self.pastes.retain(|paste| !paste.draft && keep_terminal(paste.panel));
            self.draft_target = target;
        }
    }
}

impl ObservedKeyboardInputs {
    #[cfg(target_os = "linux")]
    pub(crate) fn native_worker_resetter(&self, reset: impl Fn() + Send + Sync + 'static) {
        self.1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset_worker = Some(std::sync::Arc::new(reset));
    }

    pub(crate) fn reset_native_session(&self) {
        let (reset, cancel, generation, context, mut viewports) = {
            let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            state.generation = state.generation.wrapping_add(1);
            state.requests.clear();
            state.pastes.clear();
            state.drops.clear();
            state.draft_target = None;
            let surfaces: Vec<_> = state.windows.keys().copied().collect();
            state.pending_drag_cancellations.extend(surfaces);
            for window in state.windows.values_mut() {
                window.1 = None;
            }
            state.transfer_files.set_generation(state.generation);
            (
                state.reset_worker.clone(),
                state.cancel_persistence.clone(),
                state.generation,
                state.context.clone(),
                state.viewports.keys().copied().collect::<egui::ViewportIdSet>(),
            )
        };
        if let Some(cancel) = cancel {
            cancel(generation);
        }
        if let Some(reset) = reset {
            reset();
        }
        if let Some(ctx) = context {
            viewports.extend(ctx.input(|input| input.raw.viewports.keys().copied().collect::<Vec<_>>()));
            viewports.insert(egui::ViewportId::ROOT);
            viewports.insert(ctx.viewport_id());
            for viewport in viewports {
                ctx.input_mut_for(viewport, |input| {
                    input.raw.dropped_files.clear();
                    input.raw.hovered_files.clear();
                });
            }
            ctx.request_repaint();
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn take_native_drag_cancellations(&self) -> Vec<u64> {
        let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut state.pending_drag_cancellations)
            .into_iter()
            .filter(|surface| state.windows.contains_key(surface))
            .collect()
    }

    pub(crate) fn native_persistence_resetter(&self, cancel: impl Fn(u64) + Send + Sync + 'static) {
        self.1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cancel_persistence = Some(std::sync::Arc::new(cancel));
    }

    pub(crate) fn reset_native_transfers(&self) -> Vec<u64> {
        let (cancel, generation, windows) = {
            let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            state.generation = state.generation.wrapping_add(1);
            state.transfer_files.set_generation(state.generation);
            state.requests.clear();
            state.pastes.clear();
            state.drops.clear();
            (
                state.cancel_persistence.clone(),
                state.generation,
                state.windows.keys().copied().collect(),
            )
        };
        if let Some(cancel) = cancel {
            cancel(generation);
        }
        windows
    }

    pub(crate) fn is_native_drop_token(path: &std::path::Path) -> bool {
        path.starts_with("/.horizon-native-drop")
    }

    pub(crate) fn native_transfer_generation(&self) -> u64 {
        self.1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation
    }

    pub(crate) fn decode_native_transfer(
        &self,
        generation: u64,
        mime: &str,
        bytes: &[u8],
    ) -> std::io::Result<Vec<std::path::PathBuf>> {
        let files = self
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .transfer_files
            .clone();
        files.decode_transfer_payload_for_generation(generation, mime, bytes)
    }

    pub(crate) fn clear_native_transfer_files(&self) {
        let files = self
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .transfer_files
            .clone();
        if let Err(error) = files.clear() {
            tracing::warn!(%error, "failed to remove native image files during shutdown");
        }
    }

    pub(crate) fn wake_native_input(&self) {
        let context = self
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .context
            .clone();
        if let Some(context) = context {
            context.request_repaint();
        }
    }
    pub(crate) fn native_context(&self, ctx: &egui::Context) -> bool {
        let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let first = state.context.is_none();
        state.context = Some(ctx.clone());
        first
    }
    pub(crate) fn set_wayland_backend(&self, wayland: bool) {
        self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner).wayland = wayland;
    }

    pub(crate) fn is_wayland_backend(&self) -> bool {
        self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner).wayland
    }

    pub(crate) fn native_window_seen(&self, surface: u64) {
        self.1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .windows
            .entry(surface)
            .or_insert((1.0, None));
    }

    pub(crate) fn native_window_scale(&self, surface: u64, scale: f64) {
        if let Some(window) = self
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .windows
            .get_mut(&surface)
        {
            window.0 = scale;
        }
    }

    pub(crate) fn native_focus(&self, surface: u64, focused: bool) {
        let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let was_focused = state.focused_surface == Some(surface);
        if was_focused != focused {
            state.set_draft_target(None);
            state.focused_surface = focused.then_some(surface);
        }
        if (!focused || !was_focused)
            && let Some(window) = state.windows.get_mut(&surface)
        {
            window.1 = None;
        }
    }

    pub(crate) fn native_recipient_publisher(
        &self,
    ) -> impl Fn(egui::ViewportId, f64, Option<horizon_core::PanelId>, bool) + Send + Sync + 'static {
        // egui owns this callback; a strong observer would make a cycle through
        // the repaint context stored in NativeFileInputs.
        let weak = std::sync::Arc::downgrade(&self.1);
        move |viewport, scale, target, draft| {
            if let Some(state) = weak.upgrade() {
                let mut state = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(surface) = state.focused_surface {
                    state.set_draft_target(target.filter(|_| draft));
                    state.windows.insert(surface, (scale, target.map(|target| target.0)));
                    state.viewports.insert(viewport, surface);
                }
            }
        }
    }

    pub(crate) fn discard_native_drop_positions(&self, files: &[egui::DroppedFileHandle]) {
        let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .drops
            .retain(|drop| !files.iter().any(|file| file.path() == drop.token));
    }

    pub(crate) fn native_drop_position(
        &self,
        surface: u64,
        position: [f64; 2],
        paths: Vec<std::path::PathBuf>,
    ) -> Option<std::path::PathBuf> {
        let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.drops.len() >= 256 || paths.is_empty() {
            return None;
        }
        state.next_drop = state.next_drop.checked_add(1)?;
        // Each raw event carries a unique transfer token, rather than matching
        // filenames that two surfaces can drop simultaneously. Only the
        // receiving viewport resolves it to the original paths and surface.
        let token = std::path::PathBuf::from(format!("/.horizon-native-drop/{}", state.next_drop));
        state.drops.push_back(NativeDrop {
            token: token.clone(),
            surface,
            paths,
            position,
        });
        Some(token)
    }

    pub(crate) fn take_native_drop_batches(
        &self,
        viewport: egui::ViewportId,
        files: &[egui::DroppedFileHandle],
    ) -> Vec<(Vec<egui::DroppedFileHandle>, [f64; 2])> {
        let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut batches = Vec::new();
        for file in files {
            let index = state.drops.iter().position(|drop| file.path() == drop.token);
            if let Some(drop) = index.and_then(|index| state.drops.remove(index)) {
                // The event loop delivered this token to the surface's own
                // winit window. Establish routing even before keyboard focus.
                state.viewports.insert(viewport, drop.surface);
                let paths = drop
                    .paths
                    .into_iter()
                    .map(|path| std::sync::Arc::new(NativeDroppedFile(path)) as egui::DroppedFileHandle)
                    .collect();
                batches.push((paths, drop.position));
            }
        }
        batches
    }

    #[cfg(test)]
    pub(crate) fn take_native_drop_position(
        &self,
        viewport: egui::ViewportId,
        files: &[egui::DroppedFileHandle],
    ) -> Option<[f64; 2]> {
        self.take_native_drop_batches(viewport, files)
            .first()
            .map(|(_, position)| *position)
    }

    pub(crate) fn native_window(&self, surface: u64) -> Option<(f64, Option<u64>)> {
        self.1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .windows
            .get(&surface)
            .copied()
    }

    pub(crate) fn forget_native_window(&self, surface: u64) {
        let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.windows.remove(&surface);
        state.viewports.retain(|_, window| *window != surface);
        state.drops.retain(|drop| drop.surface != surface);
        if state.focused_surface == Some(surface) {
            state.set_draft_target(None);
            state.focused_surface = None;
        }
    }

    pub(crate) fn native_paste_request(&self, surface: u64) -> Option<u64> {
        let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .requests
            .retain(|_, request| request.started.elapsed() < NATIVE_PASTE_TIMEOUT);
        if state.focused_surface != Some(surface) || state.requests.len() >= 16 {
            return None;
        }
        let panel = horizon_core::PanelId(state.windows.get(&surface)?.1?);
        let viewport = *state.viewports.iter().find(|(_, window)| **window == surface)?.0;
        state.next_request = state.next_request.checked_add(1)?;
        let token = state.next_request;
        let draft = state.draft_target == Some(panel);
        state.requests.insert(
            token,
            PasteRequest {
                panel,
                viewport,
                draft,
                started: std::time::Instant::now(),
            },
        );
        drop(state);
        if draft {
            self.wake_native_input();
        }
        Some(token)
    }

    pub(crate) fn cancel_native_paste_request(&self, token: u64) {
        let removed = self
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requests
            .remove(&token);
        if removed.is_some_and(|request| request.draft) {
            self.wake_native_input();
        }
    }

    pub(crate) fn native_paste(&self, token: u64, paths: Vec<std::path::PathBuf>) {
        self.complete_native_paste(token, paths, None);
    }

    pub(crate) fn native_paste_text(&self, token: u64, text: String) {
        self.complete_native_paste(token, Vec::new(), Some(text));
    }

    fn complete_native_paste(&self, token: u64, paths: Vec<std::path::PathBuf>, text: Option<String>) {
        let context = {
            let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(request) = state.requests.remove(&token) else {
                return;
            };
            let expired = request.draft && request.started.elapsed() >= NATIVE_PASTE_TIMEOUT;
            if !expired && (!paths.is_empty() || text.as_ref().is_some_and(|text| !text.is_empty())) {
                state.pastes.push(NativePaste {
                    panel: request.panel,
                    viewport: request.viewport,
                    draft: request.draft,
                    paths,
                    text,
                });
            }
            state.context.clone()
        };
        if let Some(context) = context {
            context.request_repaint();
        }
    }

    /// Drain replies and observe requests under one lock. A completed paste
    /// must never fall between a check for pending work and the next frame.
    pub(crate) fn take_native_paste_frame(&self, ctx: &egui::Context) -> Vec<NativePaste> {
        let (pastes, pending) = {
            let mut state = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let now = std::time::Instant::now();
            let mut pending = None;
            state.requests.retain(|_, request| {
                if !request.draft {
                    return true;
                }
                let left = NATIVE_PASTE_TIMEOUT.saturating_sub(now.duration_since(request.started));
                if left.is_zero() {
                    return false;
                }
                // A field switch cancels every request for the previous field.
                pending = Some((request.panel, left));
                true
            });
            (std::mem::take(&mut state.pastes), pending)
        };
        let id = egui::Id::unique("pending_native_paste");
        ctx.data_mut(|data| {
            if let Some((panel, _)) = pending {
                data.insert_temp(id, panel);
            } else {
                data.remove::<horizon_core::PanelId>(id);
            }
        });
        if let Some((_, left)) = pending {
            ctx.request_repaint_after(left);
        }
        pastes
    }

    pub(crate) fn pending_native_paste(ctx: &egui::Context, panel: horizon_core::PanelId) -> bool {
        ctx.data(|data| data.get_temp(egui::Id::unique("pending_native_paste")) == Some(panel))
    }

    #[cfg(test)]
    pub(crate) fn take_native_pastes(&self) -> Vec<NativePaste> {
        self.take_native_paste_frame(&egui::Context::default())
    }
}

#[cfg(test)]
mod tests {
    #[derive(Debug)]
    struct TestFile(std::path::PathBuf);
    impl egui::DroppedFile for TestFile {
        fn path(&self) -> &std::path::Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("not read in routing test".into())
        }
    }

    #[test]
    fn a_late_draft_paste_cannot_restore_an_expired_request() {
        let ctx = egui::Context::default();
        let observed = super::ObservedKeyboardInputs::default();
        observed.native_window_seen(10);
        observed.native_focus(10, true);
        let panel = horizon_core::PanelId(2);
        let other = horizon_core::PanelId(3);
        observed.native_recipient_publisher()(egui::ViewportId::ROOT, 1.0, Some(panel), true);
        for drain_first in [false, true] {
            let token = observed.native_paste_request(10).unwrap();
            assert_eq!(observed.take_native_paste_frame(&ctx).len(), 0);
            assert!(super::ObservedKeyboardInputs::pending_native_paste(&ctx, panel));
            assert!(!super::ObservedKeyboardInputs::pending_native_paste(&ctx, other));
            observed.1.lock().unwrap().requests.get_mut(&token).unwrap().started = std::time::Instant::now()
                .checked_sub(super::NATIVE_PASTE_TIMEOUT)
                .expect("an expired request");
            if drain_first {
                assert_eq!(observed.take_native_paste_frame(&ctx).len(), 0);
                assert!(!super::ObservedKeyboardInputs::pending_native_paste(&ctx, panel));
            }
            observed.native_paste_text(token, "late".into());
            assert_eq!(observed.take_native_paste_frame(&ctx).len(), 0);
            assert!(!super::ObservedKeyboardInputs::pending_native_paste(&ctx, panel));
        }
    }

    #[test]
    fn native_transfers_keep_surface_and_recipient_until_consumed() {
        let observed = super::ObservedKeyboardInputs::default();
        observed.native_window_seen(10);
        observed.native_window_seen(20);
        observed.native_focus(10, true);
        observed.native_recipient_publisher()(egui::ViewportId::ROOT, 1.5, Some(horizon_core::PanelId(2)), false);
        let token = observed.native_paste_request(10).unwrap();
        observed.native_focus(10, false);
        observed.native_focus(20, true);
        observed.native_recipient_publisher()(
            egui::ViewportId::from_hash_of(20),
            2.0,
            Some(horizon_core::PanelId(3)),
            false,
        );
        assert_eq!(observed.native_window(10), Some((1.5, None)));
        assert_eq!(observed.native_window(20), Some((2.0, Some(3))));
        observed.native_paste(token, vec![std::path::PathBuf::from("/tmp/image.png")]);
        observed.native_focus(20, false);
        let pastes = observed.take_native_pastes();
        assert_eq!(pastes[0].panel, horizon_core::PanelId(2));
        assert_eq!(pastes[0].viewport, egui::ViewportId::ROOT);
        assert!(observed.take_native_pastes().is_empty());
        observed.forget_native_window(10);
        assert!(observed.native_window(10).is_none());
    }

    #[test]
    fn detached_paste_keeps_original_viewport_after_focus_changes() {
        let observed = super::ObservedKeyboardInputs::default();
        let child = egui::ViewportId::from_hash_of("detached");
        observed.native_window_seen(20);
        observed.native_focus(20, true);
        observed.native_recipient_publisher()(child, 1.0, Some(horizon_core::PanelId(3)), false);
        let token = observed.native_paste_request(20).unwrap();
        observed.forget_native_window(20);
        observed.native_window_seen(10);
        observed.native_focus(10, true);
        observed.native_recipient_publisher()(egui::ViewportId::ROOT, 1.0, Some(horizon_core::PanelId(4)), false);
        observed.native_paste(token, vec![std::path::PathBuf::from("/tmp/image.png")]);
        let paste = observed.take_native_pastes().pop().unwrap();
        assert_eq!(paste.panel, horizon_core::PanelId(3));
        assert_eq!(paste.viewport, child);
        assert!(observed.native_paste_request(20).is_none());
    }

    #[test]
    fn a_draft_change_drops_pending_and_completed_pastes_even_after_a_return() {
        let observed = super::ObservedKeyboardInputs::default();
        observed.native_window_seen(10);
        let publish = observed.native_recipient_publisher();
        let select = |panel| publish(egui::ViewportId::ROOT, 1.0, Some(horizon_core::PanelId(panel)), true);
        for change_window in [false, true] {
            observed.native_focus(10, true);
            select(1);
            let pending = observed.native_paste_request(10).unwrap();
            let ready = observed.native_paste_request(10).unwrap();
            observed.native_paste_text(ready, "map".into());
            if change_window {
                observed.native_focus(20, true);
                assert!(observed.native_paste_request(10).is_none());
                observed.native_focus(10, true);
                assert!(observed.native_paste_request(10).is_none());
            } else {
                select(2);
            }
            select(1);
            observed.native_paste_text(pending, "stale".into());
            assert!(observed.take_native_pastes().is_empty());
            let fresh = observed.native_paste_request(10).unwrap();
            observed.native_paste_text(fresh, "fresh".into());
            let received = observed.take_native_pastes();
            assert_eq!(received.len(), 1);
            assert!(received[0].draft);
            assert_eq!(received[0].text.as_deref(), Some("fresh"));
        }
    }

    #[test]
    fn cancelled_and_reset_requests_cannot_deliver_later() {
        let observed = super::ObservedKeyboardInputs::default();
        observed.native_window_seen(10);
        observed.native_focus(10, true);
        observed.native_recipient_publisher()(egui::ViewportId::ROOT, 1.0, Some(horizon_core::PanelId(2)), false);
        let token = observed.native_paste_request(10).unwrap();
        observed.cancel_native_paste_request(token);
        observed.native_paste(token, vec![std::path::PathBuf::from("/tmp/image.png")]);
        assert!(observed.take_native_pastes().is_empty());
        let token = observed.native_paste_request(10).unwrap();
        assert_eq!(observed.reset_native_transfers(), vec![10]);
        observed.native_paste(token, vec![std::path::PathBuf::from("/tmp/image.png")]);
        assert!(observed.take_native_pastes().is_empty());
        assert!(observed.native_paste_request(10).is_some());
    }

    #[test]
    fn retained_context_callback_does_not_keep_native_input_alive() {
        let observed = super::ObservedKeyboardInputs::default();
        let context = egui::Context::default();
        observed.native_context(&context);
        let weak = std::sync::Arc::downgrade(&observed.1);
        let publish = observed.native_recipient_publisher();
        context.on_end_pass(
            "test native recipient",
            std::sync::Arc::new(move |_| {
                publish(egui::ViewportId::ROOT, 1.0, None, false);
            }),
        );
        drop(observed);
        assert!(weak.upgrade().is_none());
    }

    fn raw_file(token: std::path::PathBuf) -> egui::DroppedFileHandle {
        std::sync::Arc::new(TestFile(token))
    }

    #[test]
    fn completion_admission_never_evicts_an_accepted_drop() {
        let observed = super::ObservedKeyboardInputs::default();
        let path = std::path::PathBuf::from("/tmp/image.png");
        let files: Vec<_> = (0..256)
            .map(|_| {
                raw_file(
                    observed
                        .native_drop_position(10, [1.0, 2.0], vec![path.clone()])
                        .unwrap(),
                )
            })
            .collect();
        assert!(
            observed
                .native_drop_position(10, [3.0, 4.0], vec![path.clone()])
                .is_none()
        );
        let batches = observed.take_native_drop_batches(egui::ViewportId::ROOT, &files);
        assert_eq!(batches.len(), 256);
        assert!(batches.iter().all(|(files, _)| files[0].path() == path));
        assert_eq!(
            batches.iter().map(|(_, position)| *position).collect::<Vec<_>>(),
            vec![[1.0, 2.0]; 256]
        );
    }

    #[test]
    fn text_fallback_keeps_the_original_recipient_and_cannot_cross_a_session_reset() {
        let observed = super::ObservedKeyboardInputs::default();
        observed.native_window_seen(10);
        observed.native_focus(10, true);
        observed.native_recipient_publisher()(egui::ViewportId::ROOT, 1.0, Some(horizon_core::PanelId(2)), false);
        let token = observed.native_paste_request(10).unwrap();
        observed.native_paste_text(token, "same-offer text".into());
        let paste = observed.take_native_pastes().pop().unwrap();
        assert_eq!(paste.panel, horizon_core::PanelId(2));
        assert_eq!(paste.text.as_deref(), Some("same-offer text"));
        let token = observed.native_paste_request(10).unwrap();
        observed.reset_native_session();
        observed.native_paste_text(token, "stale text".into());
        assert!(observed.take_native_pastes().is_empty());
    }

    #[test]
    fn unfocused_viewports_keep_same_filename_drops_on_their_original_surfaces() {
        let observed = super::ObservedKeyboardInputs::default();
        let child = egui::ViewportId::from_hash_of("never focused");
        let path = std::path::PathBuf::from("/tmp/same.png");
        let other = raw_file(
            observed
                .native_drop_position(20, [999.0, 999.0], vec![path.clone()])
                .unwrap(),
        );
        let first = raw_file(
            observed
                .native_drop_position(10, [1.0, 2.0], vec![path.clone()])
                .unwrap(),
        );
        let second = raw_file(
            observed
                .native_drop_position(10, [3.0, 4.0], vec![path.clone(), path.clone()])
                .unwrap(),
        );
        observed.discard_native_drop_positions(&[]);
        assert!(
            observed
                .take_native_drop_batches(child, &[raw_file(path.clone())])
                .is_empty()
        );
        let files = [raw_file("/.horizon-native-drop/stale".into()), first, second];
        let batches = observed.take_native_drop_batches(egui::ViewportId::ROOT, &files);
        assert_eq!(
            batches
                .iter()
                .map(|(files, pos)| (files.len(), *pos))
                .collect::<Vec<_>>(),
            vec![(1, [1.0, 2.0]), (2, [3.0, 4.0])]
        );
        assert!(
            batches
                .iter()
                .flat_map(|(files, _)| files)
                .all(|file| file.path() == path)
        );
        assert!(
            observed
                .take_native_drop_batches(egui::ViewportId::ROOT, &files)
                .is_empty()
        );
        assert_eq!(
            observed.take_native_drop_position(child, &[other]),
            Some([999.0, 999.0])
        );
    }

    #[test]
    fn ignored_unmapped_viewport_discards_only_its_delivered_token() {
        let observed = super::ObservedKeyboardInputs::default();
        let child = egui::ViewportId::from_hash_of("ignored unfocused");
        let path = std::path::PathBuf::from("/tmp/image.png");
        let root = raw_file(
            observed
                .native_drop_position(10, [1.0, 2.0], vec![path.clone()])
                .unwrap(),
        );
        let ignored = raw_file(
            observed
                .native_drop_position(20, [3.0, 4.0], vec![path.clone()])
                .unwrap(),
        );
        observed.discard_native_drop_positions(std::slice::from_ref(&ignored));
        assert!(observed.take_native_drop_batches(child, &[ignored]).is_empty());
        assert_eq!(
            observed.take_native_drop_position(egui::ViewportId::ROOT, &[root]),
            Some([1.0, 2.0])
        );
        let recovered = raw_file(observed.native_drop_position(20, [5.0, 6.0], vec![path]).unwrap());
        assert_eq!(
            observed.take_native_drop_position(child, &[recovered]),
            Some([5.0, 6.0])
        );
    }

    #[test]
    fn asynchronous_drop_coordinates_follow_the_payload_into_its_viewport() {
        let observed = super::ObservedKeyboardInputs::default();
        let token = raw_file(
            observed
                .native_drop_position(10, [120.0, 240.0], vec!["/tmp/a.png".into()])
                .unwrap(),
        );
        assert!(
            observed
                .take_native_drop_position(egui::ViewportId::ROOT, &[])
                .is_none()
        );
        assert_eq!(
            observed.take_native_drop_position(egui::ViewportId::ROOT, std::slice::from_ref(&token)),
            Some([120.0, 240.0])
        );
        assert!(
            observed
                .take_native_drop_position(egui::ViewportId::ROOT, &[token])
                .is_none()
        );
    }

    #[test]
    fn session_reset_never_reuses_a_raw_transfer_token() {
        let observed = super::ObservedKeyboardInputs::default();
        let old = raw_file(
            observed
                .native_drop_position(10, [1.0, 2.0], vec!["/tmp/a.png".into()])
                .unwrap(),
        );
        observed.reset_native_session();
        let new = raw_file(
            observed
                .native_drop_position(10, [3.0, 4.0], vec!["/tmp/a.png".into()])
                .unwrap(),
        );
        assert!(
            observed
                .take_native_drop_batches(egui::ViewportId::ROOT, &[old])
                .is_empty()
        );
        assert_eq!(
            observed.take_native_drop_position(egui::ViewportId::ROOT, &[new]),
            Some([3.0, 4.0])
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn session_reset_clears_every_viewport_and_cancels_each_live_native_window() {
        let observed = super::ObservedKeyboardInputs::default();
        let ctx = egui::Context::default();
        observed.native_context(&ctx);
        let child = egui::ViewportId::from_hash_of("detached hover");
        for (surface, viewport) in [(10, egui::ViewportId::ROOT), (20, child)] {
            observed.native_window_seen(surface);
            observed.native_focus(surface, true);
            observed.native_recipient_publisher()(viewport, 1.0, Some(horizon_core::PanelId(surface)), false);
            ctx.input_mut_for(viewport, |input| {
                input.raw.hovered_files.push(egui::HoveredFile::default());
                input
                    .raw
                    .dropped_files
                    .push(raw_file("/.horizon-native-drop/old".into()));
            });
        }
        // Even a window that never gained keyboard focus needs toolkit cancellation.
        observed.native_window_seen(30);
        observed.reset_native_session();
        observed.reset_native_session();
        observed.forget_native_window(30);
        for viewport in [egui::ViewportId::ROOT, child] {
            ctx.input_for(viewport, |input| {
                assert!(input.raw.hovered_files.is_empty());
                assert!(input.raw.dropped_files.is_empty());
            });
        }
        let mut cancellations = observed.take_native_drag_cancellations();
        cancellations.sort_unstable();
        assert_eq!(cancellations, vec![10, 20]);
        assert!(observed.take_native_drag_cancellations().is_empty());
        assert!(observed.native_paste_request(10).is_none());
        assert!(observed.native_paste_request(20).is_none());
    }
}
