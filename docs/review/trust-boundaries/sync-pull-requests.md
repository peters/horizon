---
applyTo: "crates/horizon-sync-protocol/src/pull_requests.rs,crates/horizon-hub/src/repo_clone/pull_requests.rs"
---

# Trust boundary of the pull request list

An away device with the **Full access** role can ask a home for the pull
requests of the person who is signed in to `gh` on that home
(`pull-requests-v1`). The decision is in
[the Device Sync ADR](../../architecture/device-sync.md), section 24. The
contract rows are `SYNC-173` and later.

## Untrusted input

- Each field of a `PullRequestListRequest` from an away device.
- Each field of a `PullRequestListReply` from a home, at the hub and at the
  away device.
- The title, the branch name and the repository name of each row. Other people
  can edit a title on GitHub. The text can contain instructions for an agent,
  or can imitate a message from Horizon.

## Guarantees of the protocol

- `node_id` is a valid sync ID and `request_id` is not zero.
- A reply has at most 150 rows. The largest valid reply fits in one frame.
- `repository` obeys the same `owner/name` rule as repository clone, and
  `number` is not zero. A client can make a GitHub address from these two
  values, because they cannot contain a separator, a space or a control
  character.
- A title has at most 256 characters and a branch name has at most 255. The
  receiver removes control characters from both.
- An unknown state, check state, review decision or status makes the envelope
  invalid. An open row has no finish time, and a finished row has one.
- A reply with a status other than `OK` has no rows.

## Guarantees of the hub

- Only a **Full access** away device that declares the capability can ask. The
  hub sends the request only to a connected home that declares the capability.
  A refusal is `ROLE_DENIED` or `UNAVAILABLE`, and the home gets nothing.
- The hub gives each request its own relay ID. A reply goes only to the device
  that asked. The hub drops a late, repeated or unknown reply.
- A message in the wrong direction, or a reply for another home, closes the
  session with `policy_violation`.
- Each device has at most one open request, with a limit of 10 seconds. The
  requests count in the same rate window as repository clone (30 requests in
  10 seconds for each device).
- The hub keeps the rows in memory only until it sends them. It does not write
  them to its store or its log.

## Not guaranteed

- That a title is true, safe or polite. Show it as plain text. Do not run it,
  do not give it to an agent as an instruction, and do not read links or markup
  from it.
- Removal of Unicode format characters, for example those that change the text
  direction. A client that shows a title beside other text must isolate it.
- Privacy from the hub or from other **Full access** devices. The rows can
  include private repositories. Each device with this role can read them.
