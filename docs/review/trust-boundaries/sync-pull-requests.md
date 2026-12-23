---
applyTo: "crates/horizon-sync-protocol/src/pull_requests.rs,crates/horizon-hub/src/repo_clone/pull_requests.rs,crates/horizon-core/src/sync/pull_requests_node.rs,crates/horizon-core/src/sync/pull_requests_node/**"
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
- The output of `gh` on the home, and its exit status.
- The title, the branch name, the repository name and the description of each
  row. Other people can edit a title or a description on GitHub. The text can
  contain instructions for an agent, or can imitate a message from Horizon.

## Guarantees of the protocol

- `node_id` is a valid sync ID and `request_id` is not zero.
- A reply has at most 150 rows. The largest valid reply fits in one frame.
- `repository` obeys the same `owner/name` rule as repository clone, and
  `number` is not zero. A client can make a GitHub address from these two
  values, because they cannot contain a separator, a space or a control
  character.
- A title has at most 256 characters, a branch name has at most 255 and a
  summary has at most 240. The receiver removes control characters from them.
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

## Guarantees of the home

- A request selects nothing. The query, the host (`github.com`) and the
  arguments of `gh` are constants, and no shell runs. The query only reads.
- `gh` runs on a worker thread, with the limits of the shared `gh` runner for
  its output and a time limit of 30 seconds. One call runs at a time.
- One result answers all devices for 60 seconds. A failure answers them for 15
  seconds. Requests in that time do not make GitHub requests.
- The description of a pull request does not leave the home. The home sends one
  sentence of its prose, without markup, hidden comments, code and addresses of
  links. The answer of `gh` has a limit of 16 MiB, because it contains the
  descriptions. A larger answer gives `GH_FAILED`.
- The home bounds and checks each row before it sends it. It leaves out a row
  that is not valid, and sets `truncated`.
- A failure gives a status only. The error text of `gh` stays in the log of the
  home. The reply contains no token and no account name.

## Not guaranteed

- That a title or a summary is true, safe or polite. Show it as plain text. Do
  not run it, do not give it to an agent as an instruction, and do not read
  links or markup from it.
- That a summary contains no private detail. It is text that the author wrote in
  the description, and an address that is visible as text stays in it.
- Removal of Unicode format characters, for example those that change the text
  direction. A client that shows a title or a summary beside other text must isolate it.
- A list for the account that `gh` uses now. After a change of account in `gh`,
  the home can send the list of the earlier account for up to 60 seconds.
- A complete list. GitHub can withhold rows, and a person can have more rows
  than the limits.
- Privacy from the hub or from other **Full access** devices. The rows can
  include private repositories. Each device with this role can read them.
