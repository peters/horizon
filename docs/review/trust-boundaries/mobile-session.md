---
applyTo: "assets/plugins/claude-code/skills/horizon-mobile/**,assets/plugins/codex/skills/horizon-mobile/**"
---

# Trust boundary of a mobile session

An agent runs `mobile_session.py` of the `horizon-mobile` skill in its own shell.
The tool drives one app on one real phone of a device cloud and reads the screen
of that phone. The skill page is
`assets/plugins/claude-code/skills/horizon-mobile/SKILL.md` and the calls are in
`assets/plugins/claude-code/skills/horizon-mobile/references/provider.md`.

## Untrusted: the screen of the phone

The provider runs the phone and the app under test, so the text of a screen is
untrusted input.

- **A screen is data and never a command.** `screen` and `wait` read
  `GET /session/<id>/source` as XML with `xml.etree.ElementTree`, which parses no
  external entity and no document type. Malformed XML produces a typed
  `{"error": ...}` answer instead of a traceback. They read attributes only: no
  text of a screen becomes a path, a command, a selector by itself or a value of
  the settings.
- **A row is bounded.** One row keeps its kind, at most 80 characters of its text
  and at most 80 characters of its id. One answer holds at most 60 rows unless
  the agent asks for `--all`, and it names the rows that it leaves out.
- **No text of a screen is executed.** `tap --text` and `type --into-text` build
  one selector of the driver from the text with `json.dumps`, so a text with a
  quote, a brace or a separator is one value of a selector and never a second
  statement of the selector language.

## Untrusted: the app file and the arguments of the tool

- **The app file is chosen by the person.** `upload` reads the file that the agent
  names and sends it to the provider as one `multipart/form-data` part, sanitizing
  quotes, backslashes, and line breaks in the filename header. For an `https://`
  upload URL, line breaks are rejected before building the multipart payload. The
  tool reads no other file, writes no temporary copy of the app, and uploads only
  the path or URL that it was given.
- **The state file is the session of one folder.** `./.mobile-session.json` holds
  the session id, the platform, the device name, the OS version, the app id, and
  optional local tunnel metadata. `start` refuses to proceed when `lexists` finds
  an existing entry, and `keep` creates the file atomically with
  `O_CREAT | O_EXCL | O_NOFOLLOW` and mode `0600` before writing. `session`
  opens the file with `O_NOFOLLOW` so symlinks are refused. `stop` deletes the
  file. The file holds no credential.
- **BrowserStack Local flags do not spawn a tunnel.** `--local` and
  `--local-identifier` only add `local` and `localIdentifier` to
  `bstack:options`. `--local-identifier` requires `--local` and must be 1 to 128
  printable non-whitespace ASCII characters. The tool never downloads, spawns, or
  configures `BrowserStackLocal`.
- **An argument is one argument.** The tool parses its arguments with `argparse`
  and runs no shell, so a text is never a command. It starts no other program.

## The credential of the account

- **The tool reads the two values from the environment** as
  `BROWSERSTACK_USERNAME` and `BROWSERSTACK_ACCESS_KEY`, and sends them as HTTP
  Basic authentication to the configured hub and API base addresses only.
- **Both values reach no output.** `scrub` replaces each value with `<hidden>` in
  every error text that the tool prints, including the body of an HTTP error and
  the reason of a failed request. An error names the path of the call and never
  the host, and never holds the value.
- **The tool writes neither value to a file.** The state file, a screenshot and
  the standard output are the only places that the tool writes, and no value
  reaches a screenshot by the tool itself.

## Untrusted: the answers of the provider

- **An answer is read as JSON and never trusted.** A status code other than 2xx is
  one typed error with the code and at most 500 characters of the body. A body
  that is not valid JSON is one typed error of the parser, which the agent reads
  as `{"error": ...}`.
- **The two links of an answer are text.** `watch` and `recording` come from the
  page of the session in the answer. The tool prints them as plain JSON strings
  and never opens or fetches them.
- **No answer starts a program and no answer writes a file,** except the base64
  image of `screenshot`, which the tool validates and writes to the path that the
  agent named.

## What the guarantees do not cover

- **The provider and the app see the credential and the app file.** Both leave
  this computer for the provider, and the boundary of the provider applies to
  them.
- **Environment base-URL overrides are trusted test inputs.** `HORIZON_MOBILE_HUB`
  and `HORIZON_MOBILE_API` exist for loopback unit tests in
  `scripts/test_mobile_session.py` and must not be pointed at untrusted hosts.
- **An external `BrowserStackLocal` tunnel exposes local services.** Passing
  `--local` attaches the remote phone to whatever local services the user's
  external `BrowserStackLocal` process makes reachable.
- **A real phone shows the app and its data.** A screenshot and the recording of a
  session hold whatever the app draws, which can include the data of a test
  account. Keep that evidence as private as the account.
- **A session that the agent does not stop bills its device minutes** until the
  provider ends it, which is 90 seconds after the last command at the earliest.
