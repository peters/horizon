# Web and app test access

## Context

The computer that runs a test owns its account. Two web profiles can have
different bindings. The app service has its own account and quota. A check
that assumes one account or a free slot can suggest a test that cannot run.

## Decision

Use one explicit, read-only capacity check per host. Report a row for each
supported web profile and a separate row for apps. Keep access failures,
an unknown response, a busy queue and a plan without slots distinct. Show
a next step even when the computer has no account.

Each product has a fixed plan endpoint. Use the existing worker limit for
both. Bind the result to the original configuration and credential revision.
Discard a result that outlives either. No check can reserve a slot, guarantee
a specific phone or authorize an upload.

The command, tool and Settings use the same check. A panel asks its own
host. An external caller needs one running host and must return to the
project if a remote board is selected. There is no host override. An agent
can ask before the person opens Settings.

## Verification

Use the [test access procedure](../testing/procedures/test-access.md) on
Linux or macOS with synthetic accounts.

- TA1 checks independent profiles and products, including a locked store,
  a queue and an invalid count.
- TA2 changes the profile and credential revision. An earlier result must
  no longer match.
- TA3 rejects misplaced or expired requests. TA4 compares a direct tool
  call, a command and the Settings card. TA5 verifies that an external
  caller on a client cannot mistake the client for the selected home.
