//! Pure state machine for conversation composer Stop-recovery stashing.
//!
//! ## Invariant
//!
//! Every piece of person-typed text is at all times in a visible or reachable
//! place (the composer draft, the stash with a visible banner, or prompt
//! history) until the person sends it, edits it, or explicitly discards the
//! panel. No automatic event (`RecoverCaseA`, `RecoverCaseD`, `PanelRestored`)
//! may destroy person-typed text.
//!
//! ## States (`RecoveryStash`)
//!
//! - `Empty`: no stashed draft; the recovery banner is hidden.
//! - `RestoredPrompt(S)`: stash holds a stopped prompt recovered from the
//!   agent's terminal input field (`"Stopped prompt kept aside"`).
//! - `SwappedDraft(U)`: stash holds the person's own unsent draft moved aside
//!   by clicking **Swap into draft** (`"Draft kept aside"`).
//!
//! ## Transition table
//!
//! `D` denotes a non-empty current composer draft, `empty` an empty draft,
//! `R` a non-empty recovered prompt with text `t_R`, `S` a stashed restored
//! prompt, and `U` a stashed swapped-out person draft. Non-whitespace texts in
//! the **History push** column are appended to `PromptHistory`.
//!
//! | Stash state | Event | Next draft | Next stash | History push | Clear error |
//! |---|---|---|---|---|---|
//! | `Empty` | `RecoverCaseA(R)` (draft empty) | `R` | `Empty` | `t_R` | yes |
//! | `RestoredPrompt(S)` | `RecoverCaseA(R)` (draft empty) | `R` | `Empty` | `S.text`, `t_R` | yes |
//! | `SwappedDraft(U)` | `RecoverCaseA(R)` (draft empty) | `R` | `SwappedDraft(U)` | `t_R` | yes |
//! | `Empty` | `RecoverCaseD(R)` (draft `D`) | `D` | `RestoredPrompt(R)` | `t_R` | no |
//! | `RestoredPrompt(S)` | `RecoverCaseD(R)` (draft `D`) | `D` | `RestoredPrompt(R)` | `S.text`, `t_R` | no |
//! | `SwappedDraft(U)` | `RecoverCaseD(R)` (draft `D`) | `D` | `SwappedDraft(U)` | `t_R` | no |
//! | `Empty` | `Swap` | unchanged | `Empty` | none | no |
//! | `RestoredPrompt(S)` | `Swap` (draft empty) | `S` | `Empty` | none | yes |
//! | `RestoredPrompt(S)` | `Swap` (draft `D`) | `S` | `SwappedDraft(D)` | none | yes |
//! | `SwappedDraft(U)` | `Swap` (draft empty) | `U` | `Empty` | none | yes |
//! | `SwappedDraft(U)` | `Swap` (draft `D`) | `U` | `SwappedDraft(D)` | none | yes |
//! | `Empty` | `Dismiss` | unchanged | `Empty` | none | no |
//! | `RestoredPrompt(S)` | `Dismiss` | unchanged | `Empty` | `S.text` | no |
//! | `SwappedDraft(U)` | `Dismiss` | unchanged | `Empty` | `U.text` | no |
//! | any | `Send(t)` | `empty` | unchanged | `t` | yes |
//! | any | `PersonEdit(D')` | `D'` | unchanged | none | no |
//! | any | `PanelRestored` | unchanged | unchanged | none | no |
//! | any | `PanelClosed` | `empty` | `Empty` | none | yes |
//!
//! Defensive routing: if `RecoverCaseA` arrives while `draft` is non-empty, it
//! executes the `RecoverCaseD` rule so an active draft is never overwritten;
//! if `RecoverCaseD` arrives while `draft` is empty, it executes the
//! `RecoverCaseA` rule. An empty recovered draft is always a no-op.
//!
//! ## Why a second recovery keeps `SwappedDraft(U)` in the stash
//!
//! When the stash already holds the person's unsent draft `U` and a second
//! Stop recovery arrives with `R`, keeping `U` in the visible banner and
//! recording `R` in prompt history is the simplest rule that preserves the
//! invariant: `D` stays in the editor, `U` (including any staged attachments)
//! stays one click away in the banner, and `R` (which was already submitted
//! before Stop) is immediately reachable with Up arrow in prompt history
//! without adding a multi-slot queue or multi-banner UI.
//!
//! ## Persistence and panel lifecycle
//!
//! `ComposerWidgetState` (draft, recovery stash, and prompt history) is
//! in-memory per panel and is not persisted to disk across full application
//! restarts.
//! - **In-process panel restart (`PanelRestored`)**: `HorizonApp` keeps the
//!   panel's `ComposerWidgetState` intact across `finish_panel_restart` while
//!   cancelling any in-flight `StopPromptRecovery` for the dead process, so
//!   both the draft and the stash survive restart safely.
//! - **Panel close (`PanelClosed`)**: closing a panel is an explicit discard
//!   that drops both `ComposerWidgetState` and `StopPromptRecovery`.
//! - **Application restart**: starts with a fresh `RecoveryStash::Empty` and
//!   no armed `StopPromptRecovery`.

use horizon_conversation::ComposerDraft;

/// State of the composer's Stop-recovery stash banner.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RecoveryStash {
    /// No stashed draft; the recovery banner is hidden.
    #[default]
    Empty,
    /// Stash holds a stopped prompt recovered from the agent's terminal input
    /// field.
    RestoredPrompt(ComposerDraft),
    /// Stash holds the person's own unsent draft moved aside by **Swap into
    /// draft**.
    SwappedDraft(ComposerDraft),
}

impl RecoveryStash {
    /// Borrow the stashed draft if one is present.
    #[must_use]
    pub const fn draft(&self) -> Option<&ComposerDraft> {
        match self {
            Self::Empty => None,
            Self::RestoredPrompt(draft) | Self::SwappedDraft(draft) => Some(draft),
        }
    }

    /// Whether a stashed draft is currently present.
    #[must_use]
    pub const fn is_some(&self) -> bool {
        !matches!(self, Self::Empty)
    }

    /// Whether the stash holds the person's own swapped-out unsent draft.
    #[must_use]
    pub const fn is_swapped_draft(&self) -> bool {
        matches!(self, Self::SwappedDraft(_))
    }
}

/// Recovery-relevant composer state passed to [`transition_recovery`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecoveryState {
    /// Current editable composer draft.
    pub draft: ComposerDraft,
    /// Current stashed draft, if any.
    pub stash: RecoveryStash,
}

/// Events handled by [`transition_recovery`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryEvent {
    /// Agent restored a stopped prompt while the composer draft was empty (Case a).
    RecoverCaseA {
        /// Plain recovered prompt text to record in prompt history.
        text: String,
        /// Full recovered draft (text and any staged attachments).
        draft: ComposerDraft,
    },
    /// Agent restored a stopped prompt while the composer held a draft (Case d).
    RecoverCaseD {
        /// Plain recovered prompt text to record in prompt history.
        text: String,
        /// Full recovered draft (text and any staged attachments).
        draft: ComposerDraft,
    },
    /// Person clicked **Swap into draft** on the recovery banner.
    Swap,
    /// Person clicked **Dismiss** on the recovery banner.
    Dismiss,
    /// Person submitted the current draft.
    Send {
        /// Submitted text to record in prompt history.
        submitted_text: String,
    },
    /// Person edited the composer draft text or attachments.
    PersonEdit {
        /// Updated composer draft.
        new_draft: ComposerDraft,
    },
    /// Panel was restarted in place; in-memory composer state survives intact.
    PanelRestored,
    /// Panel was explicitly closed by the person.
    PanelClosed,
}

/// Output of one pure [`transition_recovery`] step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryTransition {
    /// Resulting composer draft and stash state.
    pub state: RecoveryState,
    /// Non-whitespace texts to push into `PromptHistory`, in order.
    pub push_history: Vec<String>,
    /// Whether the composer should clear any displayed inline submit error.
    pub clear_submit_error: bool,
}

/// Pure transition function for composer Stop-recovery stashing.
#[must_use]
pub fn transition_recovery(state: RecoveryState, event: RecoveryEvent) -> RecoveryTransition {
    match event {
        RecoveryEvent::RecoverCaseA { text, draft } | RecoveryEvent::RecoverCaseD { text, draft } => {
            transition_recover(state, text, draft)
        }
        RecoveryEvent::Swap => transition_swap(state),
        RecoveryEvent::Dismiss => transition_dismiss(state),
        RecoveryEvent::Send { submitted_text } => {
            let mut push_history = Vec::new();
            push_non_blank(&mut push_history, submitted_text);
            RecoveryTransition {
                state: RecoveryState {
                    draft: ComposerDraft::new(),
                    stash: state.stash,
                },
                push_history,
                clear_submit_error: true,
            }
        }
        RecoveryEvent::PersonEdit { new_draft } => RecoveryTransition {
            state: RecoveryState {
                draft: new_draft,
                stash: state.stash,
            },
            push_history: Vec::new(),
            clear_submit_error: false,
        },
        RecoveryEvent::PanelRestored => RecoveryTransition {
            state,
            push_history: Vec::new(),
            clear_submit_error: false,
        },
        RecoveryEvent::PanelClosed => RecoveryTransition {
            state: RecoveryState::default(),
            push_history: Vec::new(),
            clear_submit_error: true,
        },
    }
}

fn transition_recover(state: RecoveryState, text: String, recovered: ComposerDraft) -> RecoveryTransition {
    if recovered.is_empty() {
        return RecoveryTransition {
            state,
            push_history: Vec::new(),
            clear_submit_error: false,
        };
    }

    let mut push_history = Vec::new();
    if state.draft.is_empty() {
        // Case a: composer draft is empty.
        let next_stash = match state.stash {
            RecoveryStash::Empty => RecoveryStash::Empty,
            RecoveryStash::RestoredPrompt(previous) => {
                push_non_blank(&mut push_history, previous.text);
                RecoveryStash::Empty
            }
            RecoveryStash::SwappedDraft(person_draft) => RecoveryStash::SwappedDraft(person_draft),
        };
        push_non_blank(&mut push_history, text);
        RecoveryTransition {
            state: RecoveryState {
                draft: recovered,
                stash: next_stash,
            },
            push_history,
            clear_submit_error: true,
        }
    } else {
        // Case d: composer already holds a draft.
        let next_stash = match state.stash {
            RecoveryStash::Empty => RecoveryStash::RestoredPrompt(recovered),
            RecoveryStash::RestoredPrompt(previous) => {
                push_non_blank(&mut push_history, previous.text);
                RecoveryStash::RestoredPrompt(recovered)
            }
            RecoveryStash::SwappedDraft(person_draft) => RecoveryStash::SwappedDraft(person_draft),
        };
        push_non_blank(&mut push_history, text);
        RecoveryTransition {
            state: RecoveryState {
                draft: state.draft,
                stash: next_stash,
            },
            push_history,
            clear_submit_error: false,
        }
    }
}

fn transition_swap(state: RecoveryState) -> RecoveryTransition {
    let stashed = match state.stash {
        RecoveryStash::Empty => {
            return RecoveryTransition {
                state,
                push_history: Vec::new(),
                clear_submit_error: false,
            };
        }
        RecoveryStash::RestoredPrompt(draft) | RecoveryStash::SwappedDraft(draft) => draft,
    };
    let next_stash = if state.draft.is_empty() {
        RecoveryStash::Empty
    } else {
        RecoveryStash::SwappedDraft(state.draft)
    };
    RecoveryTransition {
        state: RecoveryState {
            draft: stashed,
            stash: next_stash,
        },
        push_history: Vec::new(),
        clear_submit_error: true,
    }
}

fn transition_dismiss(state: RecoveryState) -> RecoveryTransition {
    let mut push_history = Vec::new();
    match state.stash {
        RecoveryStash::Empty => {
            return RecoveryTransition {
                state,
                push_history,
                clear_submit_error: false,
            };
        }
        RecoveryStash::RestoredPrompt(stashed) | RecoveryStash::SwappedDraft(stashed) => {
            push_non_blank(&mut push_history, stashed.text);
        }
    }
    RecoveryTransition {
        state: RecoveryState {
            draft: state.draft,
            stash: RecoveryStash::Empty,
        },
        push_history,
        clear_submit_error: false,
    }
}

fn push_non_blank(entries: &mut Vec<String>, text: String) {
    if !text.trim().is_empty() {
        entries.push(text);
    }
}

#[cfg(test)]
mod tests {
    use horizon_conversation::{ComposerDraft, PromptHistory};

    use super::{RecoveryEvent, RecoveryStash, RecoveryState, transition_recovery};

    fn draft(text: &str) -> ComposerDraft {
        let mut d = ComposerDraft::new();
        let _ = d.set_text(text.to_owned());
        d
    }

    fn all_history_entries(history: &PromptHistory) -> Vec<String> {
        let mut clone = history.clone();
        let mut out = Vec::new();
        let mut shown = String::new();
        while let Some(entry) = clone.step_prev(&shown, None) {
            shown = entry.to_owned();
            out.push(shown.clone());
        }
        out
    }

    fn is_reachable(text: &str, state: &RecoveryState, history: &PromptHistory) -> bool {
        state.draft.text == text
            || state.stash.draft().is_some_and(|d| d.text == text)
            || all_history_entries(history).iter().any(|entry| entry == text)
    }

    #[test]
    fn case_a_recovery_keeps_swapped_person_draft_in_stash() {
        let state = RecoveryState {
            draft: ComposerDraft::new(),
            stash: RecoveryStash::SwappedDraft(draft("unsent draft D")),
        };
        let out = transition_recovery(
            state,
            RecoveryEvent::RecoverCaseA {
                text: "prompt A".to_owned(),
                draft: draft("prompt A"),
            },
        );
        assert_eq!(out.state.draft.text, "prompt A");
        assert_eq!(out.state.stash, RecoveryStash::SwappedDraft(draft("unsent draft D")));
        assert_eq!(out.push_history, vec!["prompt A".to_owned()]);
        assert!(out.clear_submit_error);
    }

    #[test]
    fn case_d_recovery_keeps_swapped_person_draft_and_records_recovered_in_history() {
        let state = RecoveryState {
            draft: draft("active draft E"),
            stash: RecoveryStash::SwappedDraft(draft("unsent draft D")),
        };
        let out = transition_recovery(
            state,
            RecoveryEvent::RecoverCaseD {
                text: "prompt A".to_owned(),
                draft: draft("prompt A"),
            },
        );
        assert_eq!(out.state.draft.text, "active draft E");
        assert_eq!(out.state.stash, RecoveryStash::SwappedDraft(draft("unsent draft D")));
        assert_eq!(out.push_history, vec!["prompt A".to_owned()]);
        assert!(!out.clear_submit_error);
    }

    #[test]
    fn dismiss_on_swapped_draft_moves_person_draft_to_history() {
        let state = RecoveryState {
            draft: draft("prompt A"),
            stash: RecoveryStash::SwappedDraft(draft("unsent draft D")),
        };
        let out = transition_recovery(state, RecoveryEvent::Dismiss);
        assert_eq!(out.state.draft.text, "prompt A");
        assert_eq!(out.state.stash, RecoveryStash::Empty);
        assert_eq!(out.push_history, vec!["unsent draft D".to_owned()]);
    }

    #[test]
    fn swap_from_restored_prompt_marks_previous_draft_as_swapped_draft() {
        let state = RecoveryState {
            draft: draft("unsent draft D"),
            stash: RecoveryStash::RestoredPrompt(draft("prompt A")),
        };
        let out = transition_recovery(state, RecoveryEvent::Swap);
        assert_eq!(out.state.draft.text, "prompt A");
        assert_eq!(out.state.stash, RecoveryStash::SwappedDraft(draft("unsent draft D")));
        assert!(out.clear_submit_error);
    }

    #[test]
    fn panel_restored_preserves_draft_and_swapped_stash() {
        let state = RecoveryState {
            draft: draft("prompt A"),
            stash: RecoveryStash::SwappedDraft(draft("unsent draft D")),
        };
        let out = transition_recovery(state.clone(), RecoveryEvent::PanelRestored);
        assert_eq!(out.state, state);
        assert!(out.push_history.is_empty());
    }

    #[test]
    fn property_random_event_sequences_never_lose_person_text() {
        struct XorShift64(u64);
        impl XorShift64 {
            fn next(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                self.0 = x;
                x
            }
        }

        // Run 400 deterministic random sequences of up to 35 events each
        // (staying well below PromptHistory::MAX_HISTORY_ENTRIES = 100 so
        // history ring eviction never masks a dropped draft).
        for seed in 1_u64..=400 {
            let mut rng = XorShift64(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).max(1));
            let mut state = RecoveryState::default();
            let mut history = PromptHistory::new();
            // Every piece of person-typed text that has not been explicitly
            // overwritten by PersonEdit or discarded by PanelClosed.
            let mut tracked_texts: Vec<String> = Vec::new();
            let mut next_id = 0_u32;

            for _step in 0..35 {
                let roll = rng.next() % 100;
                let event = if roll < 22 {
                    // Person types a fresh draft when empty, or edits the current draft.
                    next_id += 1;
                    let text = format!("typed-{seed}-{next_id}");
                    // Editing replaces only the text currently in the editor.
                    let replaced = state.draft.text.clone();
                    if !replaced.is_empty() && state.stash.draft().is_none_or(|d| d.text != replaced) {
                        // If the previous draft text was already in history, keep tracking it;
                        // otherwise the person explicitly replaced their own active draft.
                        if !all_history_entries(&history).iter().any(|h| h == &replaced) {
                            tracked_texts.retain(|t| t != &replaced);
                        }
                    }
                    tracked_texts.push(text.clone());
                    RecoveryEvent::PersonEdit {
                        new_draft: draft(&text),
                    }
                } else if roll < 42 {
                    // Recovery arrives (Case a if draft is empty, Case d if non-empty).
                    next_id += 1;
                    let text = format!("recovered-{seed}-{next_id}");
                    tracked_texts.push(text.clone());
                    if state.draft.is_empty() {
                        RecoveryEvent::RecoverCaseA {
                            text: text.clone(),
                            draft: draft(&text),
                        }
                    } else {
                        RecoveryEvent::RecoverCaseD {
                            text: text.clone(),
                            draft: draft(&text),
                        }
                    }
                } else if roll < 60 {
                    RecoveryEvent::Swap
                } else if roll < 72 {
                    RecoveryEvent::Dismiss
                } else if roll < 86 {
                    if state.draft.is_empty() {
                        continue;
                    }
                    RecoveryEvent::Send {
                        submitted_text: state.draft.text.clone(),
                    }
                } else if roll < 95 {
                    RecoveryEvent::PanelRestored
                } else {
                    // Explicit panel close discards session state cleanly.
                    tracked_texts.clear();
                    history = PromptHistory::new();
                    RecoveryEvent::PanelClosed
                };

                let prev_swapped = match &state.stash {
                    RecoveryStash::SwappedDraft(d) => Some(d.text.clone()),
                    _ => None,
                };
                let is_automatic = matches!(
                    event,
                    RecoveryEvent::RecoverCaseA { .. }
                        | RecoveryEvent::RecoverCaseD { .. }
                        | RecoveryEvent::PanelRestored
                );

                let out = transition_recovery(state, event);
                state = out.state;
                for entry in out.push_history {
                    history.push(entry);
                }

                // Automatic events must never overwrite or clear a SwappedDraft.
                if is_automatic && let Some(swapped_text) = prev_swapped {
                    assert_eq!(
                        state.stash.draft().map(|d| d.text.as_str()),
                        Some(swapped_text.as_str()),
                        "seed {seed}: automatic event destroyed SwappedDraft"
                    );
                }

                // Every tracked text must remain in draft, stash, or prompt history.
                for expected in &tracked_texts {
                    assert!(
                        is_reachable(expected, &state, &history),
                        "seed {seed}: lost text {expected:?} (draft={:?}, stash={:?})",
                        state.draft.text,
                        state.stash
                    );
                }
            }
        }
    }
}
