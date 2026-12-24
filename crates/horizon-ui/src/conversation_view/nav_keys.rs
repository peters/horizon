//! Keyboard navigation ownership and dispatch for [`ConversationView`].
//!
//! # Single-owner invariant
//!
//! Each navigation key (`PageUp`, `PageDown`, `Home`, `End` and their
//! `Ctrl`/`Cmd` variants, without `Alt` or `Shift`) has at most one owner per
//! frame and writes zero bytes to the agent PTY while Conversation view is
//! active:
//!
//! - When another widget outside the panel holds keyboard focus (such as the
//!   toolbar search bar), that widget keeps all navigation keys.
//! - When the anchored model picker popup or an interactive prompt/question
//!   card is open, that surface keeps all navigation keys.
//! - When the composer or conversation find field holds focus, plain `Home`
//!   and `End` move its caret, while `Ctrl+Home`,
//!   `Ctrl+End`, `PageUp`, `PageDown`, `Ctrl+PageUp`, and `Ctrl+PageDown`
//!   scroll the conversation.
//! - When neither field holds focus (and no higher-precedence surface
//!   is active), all eight navigation keys scroll the conversation.
//! - All scroll jumps go through [`ConversationView`]'s single scroll-anchor
//!   and `scroll_to_block` path with zero direct offset writes (`PageUp` and
//!   `PageDown` are instant; `Home`, `Ctrl+Home`, `End`, and `Ctrl+End` use
//!   [`super::ScrollAnimation`] unless reduced motion is active).
//! - Terminal view bypasses this module and keeps forwarding every key to the
//!   PTY unchanged.

use egui::{Event, Key, Modifiers, Rect};
use horizon_conversation::ConversationDocument;
use horizon_core::{ConversationWorker, PageRequestStatus, Panel};

use super::{ConversationView, ConversationViewOptions};

/// Maximum navigation key presses processed from a single egui frame.
const MAX_NAV_ACTIONS_PER_FRAME: usize = 16;

/// Base navigation key handled by Conversation view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavKeyKind {
    PageUp,
    PageDown,
    Home,
    End,
}

/// Modifier class for a conversation navigation key chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavKeyModifier {
    Plain,
    Ctrl,
}

/// Classified navigation key chord (one of the eight conversation nav keys).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NavKeyChord {
    pub kind: NavKeyKind,
    pub modifier: NavKeyModifier,
}

/// Direction of a page-step scroll move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageScrollDirection {
    Up,
    Down,
}

/// Single owner assigned to a navigation key chord on a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavKeyOwner {
    /// Conversation transcript scrolls and consumes the key (0 PTY bytes).
    Conversation,
    /// Focused composer text field handles plain `Home`/`End` (0 scroll, 0 PTY bytes).
    Composer,
    /// Open model picker popup keeps its keys (0 scroll, 0 PTY bytes).
    ModelPicker,
    /// Open permission, overlay, or question card keeps its keys (0 scroll, 0 PTY bytes).
    OpenCard,
    /// The find field keeps plain Home and End. Other widgets keep all keys.
    ExternalFocus,
    /// Panel is unfocused or non-interactive (0 scroll, 0 PTY bytes).
    Inactive,
}

/// Inputs that determine single-owner navigation key routing for one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NavKeyContext {
    /// Panel has board focus, is interactive, and its viewport is focused.
    pub panel_active: bool,
    /// The panel's conversation composer text field holds egui keyboard focus.
    pub composer_focused: bool,
    /// The panel's conversation find field holds egui keyboard focus.
    pub find_field_focused: bool,
    /// The composer's anchored model picker popup is open.
    pub model_picker_open: bool,
    /// A permission, agent-overlay, or question card is active above the composer.
    pub card_open: bool,
    /// Another widget outside this panel's composer and terminal (for example
    /// the toolbar search bar or an overlay input) holds egui keyboard focus.
    pub other_widget_focused: bool,
}

/// Stack-allocated batch of conversation-owned navigation actions collected on
/// one frame (zero heap allocations on steady frames and active frames alike).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavKeyFrameActions {
    items: [NavKeyKind; MAX_NAV_ACTIONS_PER_FRAME],
    len: usize,
}

impl Default for NavKeyFrameActions {
    fn default() -> Self {
        Self::new()
    }
}

impl NavKeyFrameActions {
    /// Create an empty frame action batch.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            items: [NavKeyKind::PageUp; MAX_NAV_ACTIONS_PER_FRAME],
            len: 0,
        }
    }
    /// Whether no conversation-owned navigation key pressed this frame.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Ordered slice of navigation actions pressed this frame.
    #[must_use]
    pub fn as_slice(&self) -> &[NavKeyKind] {
        &self.items[..self.len]
    }

    fn push(&mut self, kind: NavKeyKind) {
        if self.len < MAX_NAV_ACTIONS_PER_FRAME {
            self.items[self.len] = kind;
            self.len += 1;
        }
    }
}

/// Classify an egui key event into one of the eight conversation navigation
/// chords, or `None` for any other key or modifier combination (`Alt`/`Shift`).
#[must_use]
pub const fn classify_nav_key(key: Key, modifiers: Modifiers) -> Option<NavKeyChord> {
    if modifiers.alt || modifiers.shift {
        return None;
    }
    let kind = match key {
        Key::PageUp => NavKeyKind::PageUp,
        Key::PageDown => NavKeyKind::PageDown,
        Key::Home => NavKeyKind::Home,
        Key::End => NavKeyKind::End,
        _ => return None,
    };
    let modifier = if modifiers.ctrl || modifiers.command || modifiers.mac_cmd {
        NavKeyModifier::Ctrl
    } else {
        NavKeyModifier::Plain
    };
    Some(NavKeyChord { kind, modifier })
}

const fn moves_field_caret(chord: NavKeyChord) -> bool {
    matches!(chord.modifier, NavKeyModifier::Plain) && matches!(chord.kind, NavKeyKind::Home | NavKeyKind::End)
}

/// The search editor runs before the list knows its page height. Keep
/// scrolling keys away from the editor, then restore their original order
/// for the panel to resolve focus, cards and the actual scroll action.
pub(super) fn with_find_field_keys<T>(ui: &mut egui::Ui, edit: impl FnOnce(&mut egui::Ui) -> T) -> T {
    let list_key = |event: &Event| {
        let Event::Key { key, modifiers, .. } = event else {
            return false;
        };
        classify_nav_key(*key, *modifiers).is_some_and(|chord| !moves_field_caret(chord))
    };
    if !ui.input(|input| input.events.iter().any(list_key)) {
        return edit(ui);
    }
    let mut held = Vec::new();
    ui.input_mut(|input| {
        let mut index = 0;
        input.events.retain(|event| {
            let scroll = list_key(event);
            if scroll {
                held.push((index, event.clone()));
            }
            index += 1;
            !scroll
        });
    });
    let output = edit(ui);
    ui.input_mut(|input| {
        for (index, event) in held {
            input.events.insert(index.min(input.events.len()), event);
        }
    });
    output
}

/// Resolve the single owner of `chord` under `ctx`.
///
/// Refusal checks (inactive panel, external focus such as the find bar, open
/// model picker, open card, and focused composer for plain `Home`/`End`) all
/// run before granting ownership to [`NavKeyOwner::Conversation`].
#[must_use]
pub const fn resolve_nav_key_owner(chord: NavKeyChord, ctx: NavKeyContext) -> NavKeyOwner {
    if !ctx.panel_active {
        return NavKeyOwner::Inactive;
    }
    if ctx.find_field_focused && moves_field_caret(chord) {
        return NavKeyOwner::ExternalFocus;
    }
    if ctx.other_widget_focused {
        return NavKeyOwner::ExternalFocus;
    }
    if ctx.model_picker_open {
        return NavKeyOwner::ModelPicker;
    }
    if ctx.card_open {
        return NavKeyOwner::OpenCard;
    }
    if ctx.composer_focused && moves_field_caret(chord) {
        return NavKeyOwner::Composer;
    }
    NavKeyOwner::Conversation
}

/// Compute the vertical scroll distance for one `PageUp` or `PageDown` step:
/// one scroll viewport minus one body line of context.
#[must_use]
pub fn page_scroll_step(viewport_height: f32, body_line_height: f32) -> f32 {
    if !viewport_height.is_finite() || !body_line_height.is_finite() {
        return 1.0;
    }
    (viewport_height - body_line_height).max(1.0)
}

/// Inspect and consume conversation-owned navigation keys from `ctx` for one
/// frame.
///
/// Steady frames with no matching navigation key return early after a
/// read-only scan with zero allocations and without mutating `egui::InputState`.
/// Non-conversation-owned keys (including plain `Home`/`End` while the composer
/// or the find field holds focus, all keys while the model picker, a card or another widget
/// owns focus, and every non-navigation key such as `Escape`) stay untouched.
pub fn take_conversation_nav_actions(ctx: &egui::Context, nav_ctx: NavKeyContext) -> NavKeyFrameActions {
    if !nav_ctx.panel_active || nav_ctx.other_widget_focused || nav_ctx.model_picker_open || nav_ctx.card_open {
        return NavKeyFrameActions::default();
    }

    let has_owned_event = ctx.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                Event::Key { key, modifiers, .. }
                    if classify_nav_key(*key, *modifiers)
                        .is_some_and(|chord| resolve_nav_key_owner(chord, nav_ctx) == NavKeyOwner::Conversation)
            )
        })
    });
    if !has_owned_event {
        return NavKeyFrameActions::default();
    }

    let mut actions = NavKeyFrameActions::default();
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            if let Event::Key {
                key,
                pressed,
                modifiers,
                ..
            } = event
                && let Some(chord) = classify_nav_key(*key, *modifiers)
                && resolve_nav_key_owner(chord, nav_ctx) == NavKeyOwner::Conversation
            {
                if *pressed {
                    actions.push(chord.kind);
                }
                return false;
            }
            true
        });
    });
    actions
}

/// Animate `view` to the first message of the whole history through
/// [`ConversationView::animate_to_history_top`] (instant under reduced motion). The
/// view waits at the top while older pages load, until the person scrolls or clicks.
///
/// Older-history loading is triggered solely from the resulting scroll position
/// through `VirtualListState::should_prefetch_older` -> `drive_conversation_paging_post_show`
/// (`CONV-92`), never by input kind.
pub fn jump_to_history_top(
    view: &mut ConversationView,
    _panel: &mut Panel,
    _worker: &ConversationWorker,
    _is_remote: bool,
) -> Option<PageRequestStatus> {
    let _ = view.animate_to_history_top();
    None
}

/// Frame geometry and document inputs needed to compute a page-step jump.
#[derive(Clone, Copy)]
pub struct NavPageInputs<'a> {
    pub conv_rect: Rect,
    pub doc: &'a ConversationDocument,
    pub options: ConversationViewOptions,
}

/// Apply all conversation-owned navigation actions collected on the current
/// frame through the S3 scroll-anchor and [`jump_to_history_top`] paths.
pub fn dispatch_conversation_nav_actions(
    actions: NavKeyFrameActions,
    view: &mut ConversationView,
    panel: &mut Panel,
    worker: &ConversationWorker,
    is_remote: bool,
    page: NavPageInputs<'_>,
) {
    for &kind in actions.as_slice() {
        match kind {
            NavKeyKind::PageUp => {
                view.scroll_page(PageScrollDirection::Up, page.conv_rect, page.doc, page.options);
            }
            NavKeyKind::PageDown => {
                view.scroll_page(PageScrollDirection::Down, page.conv_rect, page.doc, page.options);
            }
            NavKeyKind::Home => {
                let _ = jump_to_history_top(view, panel, worker, is_remote);
            }
            NavKeyKind::End => {
                view.animate_to_latest();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{Key, Modifiers};

    use super::{
        NavKeyChord, NavKeyContext, NavKeyKind, NavKeyModifier, NavKeyOwner, classify_nav_key, page_scroll_step,
        resolve_nav_key_owner,
    };

    const ALL_EIGHT: [(Key, Modifiers, NavKeyKind, NavKeyModifier); 8] = [
        (Key::PageUp, Modifiers::NONE, NavKeyKind::PageUp, NavKeyModifier::Plain),
        (
            Key::PageDown,
            Modifiers::NONE,
            NavKeyKind::PageDown,
            NavKeyModifier::Plain,
        ),
        (Key::Home, Modifiers::NONE, NavKeyKind::Home, NavKeyModifier::Plain),
        (Key::End, Modifiers::NONE, NavKeyKind::End, NavKeyModifier::Plain),
        (Key::PageUp, Modifiers::CTRL, NavKeyKind::PageUp, NavKeyModifier::Ctrl),
        (
            Key::PageDown,
            Modifiers::CTRL,
            NavKeyKind::PageDown,
            NavKeyModifier::Ctrl,
        ),
        (Key::Home, Modifiers::CTRL, NavKeyKind::Home, NavKeyModifier::Ctrl),
        (Key::End, Modifiers::CTRL, NavKeyKind::End, NavKeyModifier::Ctrl),
    ];

    #[test]
    fn classifies_exact_eight_keys_and_ignores_shift_alt_and_escape() {
        for (key, mods, kind, modifier) in ALL_EIGHT {
            assert_eq!(
                classify_nav_key(key, mods),
                Some(NavKeyChord { kind, modifier }),
                "expected classification for {key:?} + {mods:?}"
            );
            assert_eq!(
                classify_nav_key(key, mods | Modifiers::SHIFT),
                None,
                "Shift chord must not classify as conversation nav key"
            );
            assert_eq!(
                classify_nav_key(key, mods | Modifiers::ALT),
                None,
                "Alt chord must not classify as conversation nav key"
            );
        }
        assert_eq!(classify_nav_key(Key::Escape, Modifiers::NONE), None);
        assert_eq!(classify_nav_key(Key::Escape, Modifiers::CTRL), None);
        assert_eq!(classify_nav_key(Key::C, Modifiers::CTRL), None);
        assert_eq!(classify_nav_key(Key::ArrowUp, Modifiers::NONE), None);
        assert_eq!(
            classify_nav_key(Key::Home, Modifiers::MAC_CMD),
            Some(NavKeyChord {
                kind: NavKeyKind::Home,
                modifier: NavKeyModifier::Ctrl,
            })
        );
    }

    #[test]
    fn find_editor_keeps_selection_keys_and_restores_navigation_events_in_order() {
        let mut original = Vec::new();
        let mut expected = Vec::new();
        for (key, modifiers, kind, modifier) in ALL_EIGHT {
            for pressed in [true, false] {
                for extra in [Modifiers::NONE, Modifiers::SHIFT, Modifiers::ALT] {
                    let event = egui::Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed,
                        repeat: false,
                        modifiers: modifiers | extra,
                    };
                    if extra != Modifiers::NONE
                        || (modifier == NavKeyModifier::Plain && matches!(kind, NavKeyKind::Home | NavKeyKind::End))
                    {
                        expected.push(event.clone());
                    }
                    original.push(event);
                }
            }
        }
        let mut output = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            ui.input_mut(|input| input.events.clone_from(&original));
            super::with_find_field_keys(ui, |ui| ui.input(|input| assert_eq!(input.events, expected)));
            ui.input(|input| assert_eq!(input.events, original));
        });
        output.textures_delta.clear();
    }

    #[test]
    fn ownership_table_assigns_single_owner_across_all_contexts() {
        type OwnerExpectation = fn(NavKeyChord) -> NavKeyOwner;

        let cases: [(&str, NavKeyContext, OwnerExpectation); 7] = [
            ("inactive", NavKeyContext::default(), |_| NavKeyOwner::Inactive),
            (
                "unfocused composer",
                NavKeyContext {
                    panel_active: true,
                    ..NavKeyContext::default()
                },
                |_| NavKeyOwner::Conversation,
            ),
            (
                "focused composer",
                NavKeyContext {
                    panel_active: true,
                    composer_focused: true,
                    ..NavKeyContext::default()
                },
                |chord| {
                    if chord.modifier == NavKeyModifier::Plain
                        && matches!(chord.kind, NavKeyKind::Home | NavKeyKind::End)
                    {
                        NavKeyOwner::Composer
                    } else {
                        NavKeyOwner::Conversation
                    }
                },
            ),
            (
                "focused find field",
                NavKeyContext {
                    panel_active: true,
                    find_field_focused: true,
                    ..NavKeyContext::default()
                },
                |chord| {
                    if chord.modifier == NavKeyModifier::Plain
                        && matches!(chord.kind, NavKeyKind::Home | NavKeyKind::End)
                    {
                        NavKeyOwner::ExternalFocus
                    } else {
                        NavKeyOwner::Conversation
                    }
                },
            ),
            (
                "model picker open",
                NavKeyContext {
                    panel_active: true,
                    composer_focused: true,
                    model_picker_open: true,
                    ..NavKeyContext::default()
                },
                |_| NavKeyOwner::ModelPicker,
            ),
            (
                "card open",
                NavKeyContext {
                    panel_active: true,
                    composer_focused: false,
                    card_open: true,
                    ..NavKeyContext::default()
                },
                |_| NavKeyOwner::OpenCard,
            ),
            (
                "other widget focused",
                NavKeyContext {
                    panel_active: true,
                    composer_focused: false,
                    other_widget_focused: true,
                    ..NavKeyContext::default()
                },
                |_| NavKeyOwner::ExternalFocus,
            ),
        ];

        for (label, ctx, expected_fn) in cases {
            for (key, mods, kind, modifier) in ALL_EIGHT {
                let chord = NavKeyChord { kind, modifier };
                assert_eq!(
                    resolve_nav_key_owner(chord, ctx),
                    expected_fn(chord),
                    "context={label} key={key:?} mods={mods:?}"
                );
            }
        }
    }

    #[test]
    fn page_scroll_step_is_viewport_minus_one_line_with_positive_floor() {
        assert!((page_scroll_step(500.0, 22.4) - 477.6).abs() < 1e-4);
        assert!((page_scroll_step(20.0, 22.4) - 1.0).abs() < 1e-4);
        assert!((page_scroll_step(f32::NAN, 22.4) - 1.0).abs() < 1e-4);
    }
}
