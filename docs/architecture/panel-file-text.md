# Text files from panel output

Accepted on 2026-12-31. This decision applies to the panel file fetch and the
preview in `horizon-sync-protocol`, `horizon-hub` and `horizon-core`
(`SYNC-54`, `SYNC-56`, `SYNC-60`).

## Context

An agent names the files that it writes. Many of them are text: Markdown notes,
logs, CSV tables and source code. An away device could open only a picture, a
PDF file or a video from such a path. The home refused text by its type.

That refusal was also the guard of the sign-in files of agents. Programs keep
tokens as text in hidden folders of the home folder, for example
`~/.claude/.credentials.json`. The home serves pictures from these folders. A
rule that only adds text would open the sign-in files.

## Decision

- **Capability.** Text needs `panel-file-fetch-text-v1` from the home, the hub
  and the away device. Without it, the home and the hub refuse text with
  `PanelFileOutcome::Refused`, so an older peer never gets an unknown type.
- **Place in `Welcome`.** The hub adds the capability last, and only for a peer
  that names it. The list of a publisher is full at the 32 names that an old
  build accepts. Each build that names this capability accepts 64 names
  (`MAX_WELCOME_CAPABILITIES`), so the name can go above 32 and takes the place
  of no other name. The `Hello` of a home with all functions now has 32 names,
  which is its limit. The next home capability needs a different solution.
- **One type.** Each text file has the media type `text/plain`, also Markdown,
  HTML, SVG and scripts. The home does not tell a receiver to run or draw the
  content. A receiver can use the name in the path to select a view.
- **Content decides.** The first part of the file must be UTF-8 without a NUL
  byte. The end of the part can cut a character. The known binary formats come
  first, so a PDF file stays a PDF file. The name alone never makes a file
  text. The home and the hub examine only the first part (at most 256 KiB), so
  a receiver must accept wrong bytes after it.
- **Text has a stricter place rule than pictures.** The place rules, the owner
  check and the 20 MiB limit of `SYNC-56` apply first. Then `refused_text`
  examines the real path, after each link is resolved:
  - The home refuses text with a hidden file or folder in its path below the
    served root, and text below `Library` in the home folder. `.github` is
    permitted, because it holds project files. Markdown is permitted, because
    agents keep notes and plans in their hidden folders.
  - The home refuses names that hold a secret by custom, for example
    `*.pem`, `*.key` and `*.tfstate`, and data files such as `credentials*`,
    `secret*` and `auth.json`. Source code such as `credentials.rs` is served.
  - The home refuses text with the mark of a private key in its first part, also
    in Markdown: PEM, OpenSSH, SSH2, OpenPGP, PuTTY and age. This also refuses
    a document or source file that quotes such a mark.
  - A complete upload of the same panel is exempt. A device sent that file.
- **The desktop client does not declare the capability.** It has no view for
  the text of a remote file. It gets the same refusal as before.

Limits: the rule for names is a list of customs. It cannot find a token in a
file with an ordinary name in a visible folder. The panel must still show the
path, the file setting must be on, and the device must have **Full access**.
Such a device can also read the file in a terminal of the home. Source code in
a worktree below a hidden folder is refused. The refusal is the same as for
each other file, and the log of the home gives the reason.

## Verification

- `text_is_utf8_without_nul_and_comes_after_the_known_formats`: text of
  different kinds gets `text/plain`. A NUL byte, a different encoding and an
  empty part get no type.
- `serves_text_only_when_negotiated_and_keeps_sign_in_files_closed`: the home
  serves Markdown, CSV, HTML and logs with the capability and refuses the same
  files without it. It refuses a sign-in file, a link to it with a Markdown
  name, `.env` and a binary file with a Markdown name.
- `sync_file_text_rule_keeps_sign_in_files_closed` and
  `sync_file_text_rule_lets_notes_source_and_logs_through`: the place rule for
  text.
- `hub_relays_video_and_text_only_when_both_peers_declare_them`: the hub relays
  text between peers with the capability. An older device gets a refusal and
  its session stays open.
- `sync_longest_welcome_stays_within_the_capability_limit`: the name for text
  comes after a full list and removes no name from it.
- [`PFILE-01`, `PFILE-02` and `PFILE-04`](../testing/procedures/sync-panel-file-fetch.md)
  run these tests.
