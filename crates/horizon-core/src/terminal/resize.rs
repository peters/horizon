use crate::config::ConversationPtyWidthMode;
use crate::panel::PanelView;

use super::{Msg, TermMode, Terminal, TerminalDimensions, WindowSize};

/// Minimum PTY column count kept for agent panels in Conversation view so
/// agent programs do not hard-wrap banners, cards, or tables into narrow rows
/// and do not repaint scrollback on narrow panel drags.
pub const CONVERSATION_MIN_PTY_COLS: u16 = 120;

/// Minimum PTY row count kept for agent panels in Conversation view so
/// interactive overlays (model pickers, permission cards, multi-question forms)
/// have room without vertical truncation and height drags inside the floor do
/// not emit `SIGWINCH`.
pub const CONVERSATION_MIN_PTY_ROWS: u16 = 30;

/// Terminal grid dimensions in character cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalGridSize {
    pub rows: u16,
    pub cols: u16,
}

impl TerminalGridSize {
    #[must_use]
    pub const fn new(rows: u16, cols: u16) -> Self {
        Self { rows, cols }
    }

    #[must_use]
    const fn clamped(self) -> Self {
        Self {
            rows: if self.rows < 1 { 1 } else { self.rows },
            cols: if self.cols < 2 { 2 } else { self.cols },
        }
    }
}

/// Inputs to [`resolve_pty_grid_size`], the single policy function that decides
/// the target PTY size for a panel from its layout size in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtySizePolicy {
    /// Active view mode of the panel (`Conversation` or `Terminal`).
    pub view: PanelView,
    /// Whether `features.conversation_view` is enabled.
    pub conversation_view_enabled: bool,
    /// Configured PTY width policy for conversation panels.
    pub pty_width_mode: ConversationPtyWidthMode,
    /// Whether this panel kind supports Conversation view.
    pub has_conversation_reader: bool,
    /// Whether this panel has opened Conversation view in this session.
    /// Panels that start in Terminal view and never open Conversation keep
    /// unchanged behavior.
    pub has_opened_conversation: bool,
    /// Live grid dimensions of a synced mirror panel on an away device.
    /// Highest precedence: overrides remote fit leases and local policy.
    pub mirror_dimensions: Option<TerminalGridSize>,
    /// Current grid dimensions while a remote Fit-to-This-Device lease locks
    /// local resizing (`resize_locked`). Second precedence: overrides local
    /// policy, after `mirror_dimensions`.
    pub locked_dimensions: Option<TerminalGridSize>,
}

/// Compute the target PTY grid size for a panel from its layout size in cells
/// and its policy inputs.
///
/// Precedence order (highest to lowest):
/// 1. `policy.mirror_dimensions`: live dimensions of a mirrored panel on an
///    away device.
/// 2. `policy.locked_dimensions`: current dimensions under a remote
///    Fit-to-This-Device lease (`resize_locked`).
/// 3. Local conversation PTY width policy (`policy.pty_width_mode`).
///
/// UI and headless callers must route all PTY size decisions through this
/// function rather than computing minimum widths inline. Every returned
/// dimension is clamped to at least 1 row and 2 columns.
#[must_use]
pub const fn resolve_pty_grid_size(panel_cells: TerminalGridSize, policy: PtySizePolicy) -> TerminalGridSize {
    match (policy.mirror_dimensions, policy.locked_dimensions) {
        (Some(mirror), _) => mirror.clamped(),
        (None, Some(locked)) => locked.clamped(),
        (None, None) => {
            let panel = panel_cells.clamped();
            match (
                policy.pty_width_mode,
                policy.conversation_view_enabled,
                policy.has_conversation_reader,
                policy.view,
                policy.has_opened_conversation,
            ) {
                (ConversationPtyWidthMode::FollowPanel, _, _, _, _)
                | (ConversationPtyWidthMode::Fixed, false, _, _, _)
                | (ConversationPtyWidthMode::Fixed, true, false, _, _)
                | (ConversationPtyWidthMode::Fixed, true, true, PanelView::Terminal, false) => panel,
                (ConversationPtyWidthMode::Fixed, true, true, PanelView::Conversation, _)
                | (ConversationPtyWidthMode::Fixed, true, true, PanelView::Terminal, true) => TerminalGridSize {
                    rows: if panel.rows < CONVERSATION_MIN_PTY_ROWS {
                        CONVERSATION_MIN_PTY_ROWS
                    } else {
                        panel.rows
                    },
                    cols: if panel.cols < CONVERSATION_MIN_PTY_COLS {
                        CONVERSATION_MIN_PTY_COLS
                    } else {
                        panel.cols
                    },
                },
            }
        }
    }
}

pub(super) fn queue_debounced_pty_resize(
    pending_pty_resize: &mut Option<std::time::Instant>,
    requested_at: std::time::Instant,
) {
    pending_pty_resize.get_or_insert(requested_at);
}

pub(super) fn should_debounce_pty_resize(pty_resized: bool, mode: TermMode) -> bool {
    pty_resized && !mode.contains(TermMode::ALT_SCREEN)
}

impl Terminal {
    pub fn resize(&mut self, rows: u16, cols: u16, cell_width: u16, cell_height: u16) {
        self.resize_with_policy(rows, cols, cell_width, cell_height, false);
    }

    pub fn resize_immediately(&mut self, rows: u16, cols: u16, cell_width: u16, cell_height: u16) {
        self.resize_with_policy(rows, cols, cell_width, cell_height, true);
    }

    fn resize_with_policy(&mut self, rows: u16, cols: u16, cell_width: u16, cell_height: u16, immediate: bool) {
        if self.sync_mirror.is_some() {
            (self.cell_width, self.cell_height) = (cell_width.max(1), cell_height.max(1));
            return;
        }
        let rows = rows.max(1);
        let cols = cols.max(2);
        let cell_width = cell_width.max(1);
        let cell_height = cell_height.max(1);
        let mode = self.mode();

        if rows == self.rows && cols == self.cols && cell_width == self.cell_width && cell_height == self.cell_height {
            if immediate {
                if self.pending_pty_resize.is_some() || !self.pty_resized {
                    self.send_pty_resize();
                }
            } else {
                self.flush_pending_pty_resize();
            }
            return;
        }

        self.rows = rows;
        self.cols = cols;
        self.cell_width = cell_width;
        self.cell_height = cell_height;

        // Resize the terminal grid immediately for smooth visual feedback.
        self.term.lock().resize(TerminalDimensions::new(self.rows, self.cols));
        self.output_wake.bump_generation();

        if immediate || !should_debounce_pty_resize(self.pty_resized, mode) {
            self.send_pty_resize();
            return;
        }

        // Keep the first deferred resize request timestamp so repeated
        // drag-resize events still flush through to the child process at a
        // bounded cadence instead of being postponed indefinitely.
        queue_debounced_pty_resize(&mut self.pending_pty_resize, std::time::Instant::now());
    }

    pub(super) fn flush_pending_pty_resize(&mut self) {
        const PTY_RESIZE_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(80);

        let Some(requested_at) = self.pending_pty_resize else {
            return;
        };
        if requested_at.elapsed() < PTY_RESIZE_DEBOUNCE {
            return;
        }
        self.send_pty_resize();
    }

    fn send_pty_resize(&mut self) {
        self.pending_pty_resize = None;
        self.pty_resized = true;
        self.pty_resize_count = self.pty_resize_count.saturating_add(1);
        let Some(sender) = &self.event_sender else { return };
        let _ = sender
            .send(Msg::Resize(self.window_size()))
            .map_err(|error| tracing::debug!("failed to resize terminal PTY: {error}"));
    }

    pub(super) fn window_size(&self) -> WindowSize {
        WindowSize {
            num_lines: self.rows,
            num_cols: self.cols,
            cell_width: self.cell_width,
            cell_height: self.cell_height,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CONVERSATION_MIN_PTY_COLS, CONVERSATION_MIN_PTY_ROWS, PtySizePolicy, Terminal, TerminalGridSize,
        resolve_pty_grid_size,
    };
    use crate::config::ConversationPtyWidthMode;
    use crate::panel::{Panel, PanelContent, PanelId, PanelKind, PanelView};
    use crate::workspace::WorkspaceId;

    fn local_policy(
        view: PanelView,
        conversation_view_enabled: bool,
        pty_width_mode: ConversationPtyWidthMode,
        has_conversation_reader: bool,
        has_opened_conversation: bool,
    ) -> PtySizePolicy {
        PtySizePolicy {
            view,
            conversation_view_enabled,
            pty_width_mode,
            has_conversation_reader,
            has_opened_conversation,
            mirror_dimensions: None,
            locked_dimensions: None,
        }
    }

    #[test]
    fn resolve_pty_grid_size_exhaustive_matrix() {
        let modes = [ConversationPtyWidthMode::FollowPanel, ConversationPtyWidthMode::Fixed];
        let views = [PanelView::Conversation, PanelView::Terminal];
        let sizes = [
            (0, 0),
            (0, 1),
            (1, 0),
            (1, 1),
            (1, 2),
            (15, 40),
            (15, 62),
            (29, 119),
            (CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS),
            (20, 140),
            (45, 80),
            (45, 160),
            (1000, 2000),
            (u16::MAX, u16::MAX),
        ];

        for mode in modes {
            for conversation_view_enabled in [false, true] {
                for has_conversation_reader in [false, true] {
                    for view in views {
                        for has_opened_conversation in [false, true] {
                            let policy = local_policy(
                                view,
                                conversation_view_enabled,
                                mode,
                                has_conversation_reader,
                                has_opened_conversation,
                            );
                            let floor_active = mode == ConversationPtyWidthMode::Fixed
                                && conversation_view_enabled
                                && has_conversation_reader
                                && (view == PanelView::Conversation || has_opened_conversation);

                            for (panel_rows, panel_cols) in sizes {
                                let clamped_rows = panel_rows.max(1);
                                let clamped_cols = panel_cols.max(2);
                                let expected = if floor_active {
                                    TerminalGridSize::new(
                                        clamped_rows.max(CONVERSATION_MIN_PTY_ROWS),
                                        clamped_cols.max(CONVERSATION_MIN_PTY_COLS),
                                    )
                                } else {
                                    TerminalGridSize::new(clamped_rows, clamped_cols)
                                };
                                let actual =
                                    resolve_pty_grid_size(TerminalGridSize::new(panel_rows, panel_cols), policy);
                                assert_eq!(actual, expected, "panel={panel_rows}x{panel_cols} policy={policy:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn resolve_pty_grid_size_property_never_smaller_than_panel_and_exact_when_inactive() {
        let rows_samples = [0, 1, 2, 10, 29, 30, 31, 60, 500, u16::MAX];
        let cols_samples = [0, 1, 2, 40, 62, 119, 120, 121, 200, 1000, u16::MAX];

        for mode in [ConversationPtyWidthMode::FollowPanel, ConversationPtyWidthMode::Fixed] {
            for conversation_view_enabled in [false, true] {
                for has_conversation_reader in [false, true] {
                    for view in [PanelView::Conversation, PanelView::Terminal] {
                        for has_opened_conversation in [false, true] {
                            let policy = local_policy(
                                view,
                                conversation_view_enabled,
                                mode,
                                has_conversation_reader,
                                has_opened_conversation,
                            );
                            let floor_active = mode == ConversationPtyWidthMode::Fixed
                                && conversation_view_enabled
                                && has_conversation_reader
                                && (view == PanelView::Conversation || has_opened_conversation);

                            for rows in rows_samples {
                                for cols in cols_samples {
                                    let clamped = TerminalGridSize::new(rows.max(1), cols.max(2));
                                    let resolved = resolve_pty_grid_size(TerminalGridSize::new(rows, cols), policy);

                                    if floor_active {
                                        assert!(
                                            resolved.rows >= clamped.rows && resolved.cols >= clamped.cols,
                                            "fixed policy must never shrink below panel: {resolved:?} < {clamped:?}"
                                        );
                                        assert!(
                                            resolved.rows >= CONVERSATION_MIN_PTY_ROWS
                                                && resolved.cols >= CONVERSATION_MIN_PTY_COLS,
                                            "fixed policy must enforce floor: {resolved:?}"
                                        );
                                    } else {
                                        assert_eq!(
                                            resolved, clamped,
                                            "inactive policy must equal clamped panel size for {policy:?}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn resolve_pty_grid_size_precedence_mirror_then_remote_fit_lease_then_local_policy() {
        let mirror = TerminalGridSize::new(24, 80);
        let locked = TerminalGridSize::new(20, 70);
        let panel = TerminalGridSize::new(15, 40);

        // 1. Mirror dimensions beat both remote fit lease and Fixed local policy.
        let mirror_and_locked = PtySizePolicy {
            mirror_dimensions: Some(mirror),
            locked_dimensions: Some(locked),
            ..local_policy(
                PanelView::Conversation,
                true,
                ConversationPtyWidthMode::Fixed,
                true,
                true,
            )
        };
        assert_eq!(resolve_pty_grid_size(panel, mirror_and_locked), mirror);

        // 2. Remote fit lease (resize_locked) beats Fixed local policy when not mirrored.
        let locked_only = PtySizePolicy {
            mirror_dimensions: None,
            locked_dimensions: Some(locked),
            ..local_policy(
                PanelView::Conversation,
                true,
                ConversationPtyWidthMode::Fixed,
                true,
                true,
            )
        };
        assert_eq!(resolve_pty_grid_size(panel, locked_only), locked);

        // 3. Degenerate mirror or locked dimensions still clamp to 1x2.
        let degenerate_mirror = PtySizePolicy {
            mirror_dimensions: Some(TerminalGridSize::new(0, 0)),
            locked_dimensions: Some(locked),
            ..local_policy(
                PanelView::Conversation,
                true,
                ConversationPtyWidthMode::Fixed,
                true,
                true,
            )
        };
        assert_eq!(
            resolve_pty_grid_size(panel, degenerate_mirror),
            TerminalGridSize::new(1, 2)
        );

        // 4. Without mirror or remote fit lease, local Fixed policy applies.
        let local_only = local_policy(
            PanelView::Conversation,
            true,
            ConversationPtyWidthMode::Fixed,
            true,
            true,
        );
        assert_eq!(
            resolve_pty_grid_size(panel, local_only),
            TerminalGridSize::new(CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS)
        );
    }

    #[test]
    fn panel_pty_size_policy_tracks_conversation_entry_and_precedence() {
        // Agent panel starting in Terminal view never gets floor until it enters Conversation.
        let mut agent = Panel::from_content(
            PanelId(1),
            WorkspaceId(1),
            PanelKind::Claude,
            PanelContent::Terminal(Terminal::new_static(24, 80, 100, false, b"", false)),
        );
        assert!(!agent.has_opened_conversation());
        assert!(agent.set_view(PanelView::Terminal));
        assert!(!agent.has_opened_conversation());

        let policy_before_entry = agent.pty_size_policy(true, ConversationPtyWidthMode::Fixed, false);
        assert_eq!(
            resolve_pty_grid_size(TerminalGridSize::new(15, 62), policy_before_entry),
            TerminalGridSize::new(15, 62)
        );

        // Entering Conversation marks conversation_view_entered; switching back to Terminal keeps floor.
        assert_eq!(agent.toggle_view(true), Some(PanelView::Conversation));
        assert!(agent.has_opened_conversation());
        assert_eq!(agent.toggle_view(true), Some(PanelView::Terminal));
        assert!(agent.has_opened_conversation());
        let policy_after_entry = agent.pty_size_policy(true, ConversationPtyWidthMode::Fixed, false);
        assert_eq!(
            resolve_pty_grid_size(TerminalGridSize::new(15, 62), policy_after_entry),
            TerminalGridSize::new(CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS)
        );

        // Remote fit lease (resize_locked) overrides Fixed policy with current terminal size (24x80).
        let policy_locked = agent.pty_size_policy(true, ConversationPtyWidthMode::Fixed, true);
        assert_eq!(
            resolve_pty_grid_size(TerminalGridSize::new(15, 62), policy_locked),
            TerminalGridSize::new(24, 80)
        );

        // Shell panel ignores mark_conversation_view_entered and never gets floor.
        let mut shell = Panel::from_content(
            PanelId(2),
            WorkspaceId(1),
            PanelKind::Shell,
            PanelContent::Terminal(Terminal::new_static(24, 80, 100, false, b"", false)),
        );
        shell.mark_conversation_view_entered();
        assert!(!shell.has_opened_conversation());
        let shell_policy = shell.pty_size_policy(true, ConversationPtyWidthMode::Fixed, false);
        assert_eq!(
            resolve_pty_grid_size(TerminalGridSize::new(15, 62), shell_policy),
            TerminalGridSize::new(15, 62)
        );

        // Mirrored away panel uses mirror_dimensions over both resize_locked and Fixed policy.
        let (mirror_term, _handle) = Terminal::spawn_synced_mirror(28, 96, 100);
        let mut mirrored = Panel::from_content(
            PanelId(3),
            WorkspaceId(1),
            PanelKind::Claude,
            PanelContent::Terminal(mirror_term),
        );
        mirrored.mark_conversation_view_entered();
        let mirror_policy = mirrored.pty_size_policy(true, ConversationPtyWidthMode::Fixed, true);
        assert_eq!(
            resolve_pty_grid_size(TerminalGridSize::new(15, 40), mirror_policy),
            TerminalGridSize::new(28, 96)
        );
    }

    #[test]
    fn unchanged_resize_and_commit_dispatch_zero_extra_pty_resizes() {
        let mut terminal = Terminal::new_static(
            CONVERSATION_MIN_PTY_ROWS,
            CONVERSATION_MIN_PTY_COLS,
            100,
            false,
            b"",
            false,
        );
        // First resize establishes initial PTY size.
        terminal.resize_immediately(CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS, 8, 17);
        assert_eq!(terminal.pty_resize_count(), 1);

        // Repeated identical resize and immediate commit must send zero extra PTY resizes.
        terminal.resize(CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS, 8, 17);
        terminal.resize_immediately(CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS, 8, 17);
        assert_eq!(terminal.pty_resize_count(), 1);

        // Sweeping panel width across 40..=119 under Fixed policy resolves to 30x120 and sends zero extra resizes.
        let policy = local_policy(
            PanelView::Conversation,
            true,
            ConversationPtyWidthMode::Fixed,
            true,
            true,
        );
        for cols in 40..=119 {
            for rows in 10..=CONVERSATION_MIN_PTY_ROWS {
                let target = resolve_pty_grid_size(TerminalGridSize::new(rows, cols), policy);
                assert_eq!(
                    target,
                    TerminalGridSize::new(CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS)
                );
                terminal.resize(target.rows, target.cols, 8, 17);
                terminal.resize_immediately(target.rows, target.cols, 8, 17);
            }
        }
        assert_eq!(terminal.pty_resize_count(), 1);

        // Debounced resize followed by immediate commit flushes once.
        terminal.resize(CONVERSATION_MIN_PTY_ROWS, 130, 8, 17);
        assert_eq!(terminal.pty_resize_count(), 1);
        terminal.resize_immediately(CONVERSATION_MIN_PTY_ROWS, 130, 8, 17);
        assert_eq!(terminal.pty_resize_count(), 2);

        // Subsequent redundant immediate commit sends nothing.
        terminal.resize_immediately(CONVERSATION_MIN_PTY_ROWS, 130, 8, 17);
        assert_eq!(terminal.pty_resize_count(), 2);
    }
}
