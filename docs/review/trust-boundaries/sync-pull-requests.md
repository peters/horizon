---
applyTo: "crates/horizon-sync-protocol/src/pull_requests.rs,crates/horizon-sync-protocol/src/github_references.rs,crates/horizon-hub/src/repo_clone/pull_requests.rs,crates/horizon-core/src/sync/pull_requests_node.rs,crates/horizon-core/src/sync/pull_requests_node/**,crates/horizon-core/src/agent_work/pr_links.rs,crates/horizon-core/src/agent_work/pr_links/**"
---

# Trust boundary of the pull request list

An away device with the **Full access** role can ask a home for the pull
requests of the person who is signed in to `gh` on that home
(`pull-requests-v1`), and for a small copy of the first picture in the
description of one of them (`pull-request-pictures-v1`). It can also ask what one
pull request, issue, commit or workflow run on GitHub is
(`github-references-v1`). The decisions are in
[the Device Sync ADR](../../architecture/device-sync.md), sections 24, 25 and 55.
The contract rows are `SYNC-173` to `SYNC-178`, `SYNC-211` to `SYNC-213`,
`SYNC-236` and `SYNC-240`.

## Untrusted input

- Each field of a `PullRequestListRequest` from an away device.
- Each field of a `PullRequestListReply` from a home, at the hub and at the
  away device.
- Each field of a `PullRequestPictureRequest` and a `PullRequestPictureReply`, at
  the same places.
- Each field of a `GithubReferenceRequest` and a `GithubReferenceReply`, at the same
  places. The repository and the target often come from a text of an agent.
- The output of `gh` on the home, and its exit status.
- The title, the branch name, the repository name and the description of each
  row. Other people can edit a title or a description on GitHub. The text can
  contain instructions for an agent, or can imitate a message from Horizon.
- The rendered description that GitHub gives, each address in it, and the bytes
  that GitHub sends for a picture.
- The state and description of a commit status on a merge commit, or on a
  different commit of a default branch. Other people with status access in a
  repository can write arbitrary text in it.
- Local session logs. Claude Code writes `pr-link` records. Agy, Codex, Pi and
  Grok record terminal calls and their results.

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
- An unknown merge state does not make the envelope invalid. The receiver reads
  it as unspecified. `READY` on a row that is not open, or `CONFLICT` on a
  finished row, makes the envelope invalid.
- `panel_id` (field `13`) is optional. When it is not a valid sync ID, receive
  sanitization clears it to empty and keeps the row. Older peers skip field `13`.
- `reach` (field `14`) and `test_build` (field `15`) are optional (`SYNC-240`).
  Receive sanitization reads an unknown `reach` or a non-`UNSPECIFIED` `reach`
  on a non-merged row as `UNSPECIFIED`. `test_build` keeps only 1 to 32 ASCII
  characters in `0-9`, `A-Z`, `a-z`, `.` or `-` and is empty unless `reach` is
  `IN_TEST_BUILD`. `IN_TEST_BUILD` without a valid number reads as
  `UNSPECIFIED`, and the row always stays. Older peers skip fields `14` and `15`.
- A reply with a status other than `OK` has no rows.
- A picture reply with the status `OK` has from 3 to 262,144 bytes that start as a
  JPEG file. Each other status has no bytes. The protocol does not decode the
  picture, and does not check its width or height.
- A lookup names an `owner/name` and exactly one target: a number from 1 to
  2,147,483,647, 7 to 40 hexadecimal digits of a commit ID, or a run number that
  is not zero. No other character can get into an address or a query.
- A lookup reply has an item only with the status `OK`. A pull request in it obeys
  the rules of a row. The title and the summary of another item have the same
  limits as in a row. An unknown state reads as unspecified.

## Guarantees of the hub

- Only a **Full access** away device that declares the capability can ask. The
  hub sends the request only to a connected home that declares the capability.
  A refusal is `ROLE_DENIED` or `UNAVAILABLE`, and the home gets nothing.
- The hub gives each request its own relay ID. A reply goes only to the device
  that asked. The hub drops a late, repeated or unknown reply.
- A message in the wrong direction, or a reply for another home, closes the
  session with `policy_violation`.
- Each device has at most one open list request, one open picture request and one
  open lookup, with a limit of 10 seconds. The three kinds count in the same rate
  window as repository clone (30 requests in 10 seconds for each device).
- The hub keeps the rows, the pictures and the found items in memory only until it sends them. It does not write
  them to its store or its log.

## Guarantees of the home

- A list request selects nothing. The query is built once from constants and
  checked repository and hexadecimal build commit parts, the host is
  `github.com`, and no shell runs. The query only reads.
- When a repository in the list reports test builds, the home sends a second
  query to the same host. It has only constants, checked repository names and a
  time that the home wrote from a parsed date. It reads at most 100 commits of
  the default branch of at most 10 repositories. The device cannot change it.
- A picture request selects one row of the last list. For another repository or
  number the home starts nothing and answers `FAILED`. Only the repository and
  the number of that row go to `gh`, as variables of a constant query.
- The home downloads only from `https://private-user-images.githubusercontent.com/`.
  It does not follow a redirect, reads at most 12 MiB, and stops after 20
  seconds. It sends no token and no cookie. A description cannot make the home
  connect to a different host.
- GitHub writes a short-lived signature in the address of a picture. This
  address stays in the worker thread. It is not in a reply, in the log or in a
  file.
- The home decodes the picture with the pixel limits of the file preview, makes
  it smaller and writes a new JPEG file. The bytes and the metadata of the
  original do not go to the device. A device never decodes the original.
- At most three picture jobs run at a time, on worker threads. The home keeps
  pictures in memory only, for the rows of the last list. The largest total is
  150 pictures of 256 KiB. A failed picture waits 60 seconds.
- A lookup is one constant GraphQL query with the repository and the target as
  variables, or a `GET` of `repos/<owner>/<name>/actions/runs/<run>` on
  `github.com`. It only reads, and no shell runs. At most three lookups run at a
  time, on worker threads, with a time limit of 15 seconds. The home keeps at
  most 64 answers, in memory only.
- For the list, `gh` runs on a worker thread, with the limits of the shared `gh`
  runner for its output. The time limit is 30 seconds for the list and 10 seconds
  for the second query. One call runs at a time.
- One result answers all devices for 60 seconds. A failure answers them for 15
  seconds. Requests in that time do not make GitHub requests.
- The description of a pull request does not leave the home. The home sends one
  sentence of its prose, without markup, hidden comments, code and addresses of
  links. The answer of `gh` has a limit of 16 MiB, because it contains the
  descriptions. A larger answer gives `GH_FAILED`.
- The description of a commit status is untrusted text and does not leave the
  home. Only the checked build number leaves in `test_build`. `GithubReferenceReply`
  leaves `reach` unspecified and `test_build` empty.
- The home bounds and checks each row before it sends it. It leaves out a row
  that is not valid, and sets `truncated`.
- A failure gives a status only. The error text of `gh` stays in the log of the
  home. The reply contains no token and no account name.
- The existing worker keeps up to 64 distinct links per agent panel in memory.
  A terminal call must show `gh pr create`, a matching successful result
  and one pull request address on its own line. Check the GitHub host, the
  repository name and the number. A message or a lookup alone gives no link.
  For a Codex `item_completed` event, accept only a `CommandExecution`
  item from `unified_exec_startup`. Require status `completed` and exit
  code 0 on the item that gives the shell command and its output.
  A background task ID must come from the matching Agy command step.
  Accept the result only from the same sender in a complete system record.
  Read the exit status before the output. A failed result consumes the ID.
- Only an agent panel in the published catalog can appear in `panel_id`.
  `GithubReferenceReply` leaves `panel_id` empty. A transcript cannot add a row
  to the list from GitHub or change its review or merge state.

## Not guaranteed

- That the agent owns a pull request. A program that can write the transcript
  can also supply a false link. The link only helps the person find a panel.
- That all calls have a link. A wrapper, missing result, long record or
  ambiguous output can leave the field empty.
- That a lookup stays in the repositories that the person works with. A **Full
  access** device can ask about each item that the account of `gh` can read. This
  is not new access: a device with this role can already write in a terminal of
  the home.
- That an item exists when the reply is not `NOT_FOUND`, or does not exist when it
  is. GitHub gives this answer also for an item that the account cannot see.
- That a picture is safe to show in public or shows the change. It can contain
  private data and text with instructions. Do not give it to an agent as an
  instruction.
- That a title or a summary is true, safe or polite. Show it as plain text. Do
  not run it, do not give it to an agent as an instruction, and do not read
  links or markup from it.
- That a summary contains no private detail. It is text that the author wrote in
  the description, and an address that is visible as text stays in it.
- Removal of Unicode format characters, for example those that change the text
  direction. A client that shows a title or a summary beside other text must isolate it.
- A list for the account that `gh` uses now. After a change of account in `gh`,
  the home can send the list of the earlier account for up to 60 seconds.
- That a `READY` row can merge now, or that a person approved the merge. The
  value is up to 60 seconds old. It is information only: no part of Horizon
  merges because of it.
- A complete list. GitHub can withhold rows, and a person can have more rows
  than the limits.
- Privacy from the hub or from other **Full access** devices. The rows can
  include private repositories. Each device with this role can read them.
- Immediate panel attachment before the first transcript scan finishes, or for
  more than 64 distinct pull requests in one Claude session.
