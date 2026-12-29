# Copies of the pictures that an agent sends

Accepted on 2026-12-29. This decision applies to the session log scan in
`horizon-core`, the attention worker in `horizon-ui` and the resolver of
conversation files.

## Context

A conversation names only the path of a picture. The home reads the file each
time that a desktop or an away device shows it. Agents write pictures in
scratch folders and worktrees, and then move or delete them. On one home, more
than half of the pictures that agents sent in one week had no file at the sent
path. The person then saw an empty card for a picture that the agent had sent,
and could not open the original.

The home prepares pictures for an away device only while that device has the
panel open. A copy at that time is too late for a person who comes back later.

## Decision

Horizon keeps a private copy of each picture that a local Claude Code panel
sends with its send tool.

- **Trigger.** The scan of the session log (`agent_work/agent_pictures.rs`)
  finds each call of the tool and the paths in it. This scan runs for each
  visible agent panel, with or without an away device. It keeps the newest 256
  pictures of a session.
- **Copy.** `SentPictureKeeper` makes the copies on the attention worker, after
  the worker sent the state of the agents to the UI. One pass takes at most 8
  pictures and stops after 32 MiB. The newest picture comes first. The UI thread
  does no file work.
- **What can get a copy.** The file must open through the resolver as a file
  that the agent sent. It must be a regular file of the user with the name and
  the header of a picture, and have at most 20 MiB. The refuse list of the home
  applies to its real path. At least 1 GiB must stay free on the disk.
- **Place.** The copy is in `horizon/sent-pictures/panel-<digest>/` in the cache
  folder of the user. The folders have mode `0700` and the files have mode
  `0600`. The name of a file is the digest of its original path. A copy goes to
  a temporary name and then gets its name, so no reader gets a part of a file.
- **Use.** The original always comes first. The resolver opens the copy only
  when the original has no file (`Missing`), the conversation of the same panel
  names the path as a file that the agent sent, and the panel has a copy of that
  path. A refused path stays refused. The desktop, the picture cards of an away
  device and the transfer of a sent file use the same resolver, so they agree.
- **Isolation.** The folder of the copies is a private tree for the resolver, as
  the upload folder is. No path in a conversation can open a file in it.
- **Cleanup.** A copy leaves after 30 days. When all copies have more than
  1 GiB, the oldest copies leave first. The keeper deletes only files with a
  name that it writes itself.

A setting is not necessary. The copy stays on the computer that has the
original, and only the user can read it. A deleted picture can thus stay in
the cache for 30 days. Delete the `sent-pictures` folder to remove all copies.

### Limits

- A picture that leaves before the next scan (500 ms) gets no copy.
- The scan reads the full log after a start of Horizon. A picture that has no
  file at that time gets no copy. Thus older lost pictures do not come back.
- A picture above 20 MiB, a file of another type, and a picture of an agent
  other than Claude Code get no copy.
- The copy belongs to the panel. A new panel that continues the session makes
  its own copies from the files that are still there.
- When an agent sends a relative path, the session log and the screen must give
  the same full path. If the agent changed its folder, the copy can be unused.

## Verification

Run `cargo nextest run -p horizon-core -- kept agent_pictures sync_conversation_file`.

| Rule | Expected result | Test |
| --- | --- | --- |
| Moved original | The panel gets the bytes of the sent picture after its folder moved. | `a_sent_picture_still_loads_after_its_folder_moved` |
| Transfer | An away device gets the copy with `Ok`. Another panel gets `NotFound`. | `sync_conversation_file_serves_the_kept_copy_of_a_moved_picture` |
| Original first | A changed original wins. A folder at the path is not a missing picture. | `the_original_comes_before_the_copy` |
| Isolation | Another panel, a path that the agent did not send and another owner get nothing. The path of the copy opens nothing. | `a_copy_is_only_for_the_panel_and_the_path_that_the_agent_sent` |
| Permitted files | A credential folder, a link out of the folder, text, a large file and an almost full disk give no copy. | `only_a_picture_of_the_user_in_a_permitted_place_gets_a_copy` |
| Private folder | Modes are `0700` and `0600`. A folder that is open to others gets no copy. | `a_copy_is_private_and_follows_a_new_version`, `a_folder_that_other_users_can_open_gets_no_copy` |
| Pass limit | The newest picture comes first, and the next pass continues. | `a_pass_takes_the_newest_pictures_first_and_the_next_pass_continues` |
| Cleanup | Old copies leave, then the oldest above the limit. A foreign file stays. | `old_copies_and_the_oldest_copies_above_the_limit_leave` |
| Log scan | A growing log gives each picture one time. Other records and unsafe paths give none. | `a_scan_of_a_growing_log_finds_each_sent_picture_one_time`, `other_records_and_unsafe_paths_give_no_picture` |

For a real agent and an away device, do
[CONVO-PIC-12](../testing/procedures/sync-conversation-pictures.md#612-convo-pic-12-sent-picture-that-moved).
