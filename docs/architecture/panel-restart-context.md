# ADR for the restart of one agent panel

Accepted on 2026-12-12. This decision applies to a desktop and a home on
Linux and macOS.

## Context

A person selects **Restart** because an agent needs a new process. The
conversation can survive the old process. A monitor or a subagent of that
process can stop. A job on another computer can still run, but its result
can no longer reach the agent.

Without this information, an agent can wait for a result that will never
come. If it repeats the last operation, it can do the same work twice.

## Decision

Give the **new** process context when it resumes the same conversation.
Use the work hook of the [home restore](home-restart-drain.md#6-restored-sessions-get-a-restart-text).
The hook gives fixed text once per launch. It tells the agent to examine
jobs and their effects before it starts necessary, authorized work again.
An idle agent waits for the next request.

| Action | Result for the conversation |
|---|---|
| **Restart** in the panel menu or the sidebar | The replacement can get the context. |
| **Restart** on a mirror with **Full access** | The home makes the same decision. The away device supplies only the panel ID. |
| **Resume a session** | A switch to a different conversation cancels the request for context. |
| **Resume work** | The existing checks for an explicit continuation apply. The menu notice does not apply. |
| Automatic restart after an update | The agent stays idle. The update does not request the context. |
| Restore of a board | The existing restore rule applies. A process that stays in its holder gets no new context. |

### Delivery

1. `queue_panel_restart` records the request only if the local queue accepts
   it. A duplicate cannot change the reason for an earlier request.
2. `PanelRestarts` keeps the request for that panel while Horizon checks
   the session on a worker. A close, a rebind or a board change cancels it.
   `finish_panel_restart` takes it once, also if preparation fails.
3. The worker uses the same decision for the launch arguments and the
   context. It must resume a binding of the same kind for a local panel.
   A preassigned Claude Code ID without a transcript starts a fresh session.
4. After the old process stops, `WorkLaunch::attach_for_launch` registers the
   new owner. Only an observed Claude Code or Codex launch with a non-empty
   session ID can get `HORIZON_WORK_RESTORED_SESSION`.
5. The work hook must receive `SessionStart` with `source=resume` for that
   exact ID. It claims the notice once for the new owner. It returns
   `RESTART_CONTEXT` in `hookSpecificOutput.additionalContext`.
   The [work ledger boundary](../review/trust-boundaries/agent-work-ledger.md)
   specifies the checks and the failure cases.

## Consequences and limits

- Horizon sends no keystroke or prompt. **Continue work after restart** can
  stay off. The notice starts no turn and gives no permission.
- A message to the old process could arrive too late. A drain of the full
  home would also affect other panels. A manual restart uses neither path.
- A missing hook, a failed claim or a different session gives no context.
  A claim limits delivery to one attempt. It cannot prove that a model read
  the text.
- Other agents, SSH connections and programs on a machine have no delivery
  path under this decision. No new setting, saved field or network message
  is necessary.
- The UI keeps only the panel ID until it submits the restart. The worker
  checks the transcript and starts the process. The notice adds no work to
  idle frames.

## Verification

Run the [panel restart procedure](../testing/procedures/panel-restart-context.md)
when a row changes. Record the result for each applicable row in the PR.
The table specifies expected behavior. A run result belongs to one candidate.

| ID | Invariant | Regression test or procedure |
|---|---|---|
| PRC-1 | A manual restart marks only the exact resumed session. A fresh launch, update or rebind stays clear. | `manual_restart_marks_only_the_conversation_it_resumes` |
| PRC-2 | A close or a board change discards pending notices. A duplicate launches one process. | `cancelled_restart_notices_do_not_reach_a_later_launch` and `duplicate_restart_request_while_in_flight_is_deduplicated` |
| PRC-3 | The hook checks the event, source, owner and ID. It skips a second delivery and preserves a resume brief. | `restart_context_*` in `agent_work_hook.rs` and `agent_work/store/tests.rs` |
| PRC-4 | Both menus start a new process in the same panel. Only that conversation gets context. Idle panels get no input. | Isolated desktop in PRC-4 |
| PRC-5 | A mirror asks its home. A device without control cannot start a local replacement. | `sync::actions::tests::panel_restart` and [RIG-19](../testing/procedures/sync-contract.md#619-rig-19-restart-a-mirror-panel-on-its-home-sync-124) |
