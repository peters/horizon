---
procedure: mobile-app-session
feature: horizon-mobile skill: one app on one real phone of a device cloud
platforms: [linux, macos]
cost: paid device
destructive: no
secrets: `BROWSERSTACK_USERNAME`, `BROWSERSTACK_ACCESS_KEY`
owner: peters
---

# horizon-mobile skill test procedure

## 1. Purpose

This procedure tests the bundled `horizon-mobile` skill and its tool
`scripts/mobile_session.py`. It proves that an agent starts a session on a real
Android phone and on a real iOS phone, reads the screen, taps, types and reads
the text back, optionally attaches to an external `BrowserStackLocal` tunnel,
stops the session with a verdict, and leaves no session running.

## 2. Applicability

- Candidate: a current `horizon` build that installs the bundled skills.
- Platforms: Linux and macOS, with an agent panel or shell that has Python 3.
- The provider account of the live tasks is a paid App Automate account.
- Offline unit tests in `scripts/test_mobile_session.py` validate all command
  shapes, `--local` / `--local-identifier` capabilities, error scrubbing, and
  private state-file handling against a loopback fake cloud without paid minutes.
- This procedure does not test a gesture with two fingers or a build of an app.

## 3. Safety

> **CAUTION: EVERY SESSION USES THE DEVICE MINUTES OF THE ACCOUNT.** One minute
> of one session uses one device minute. Do the stop task of each session in the
> same run, and hold at most 2 sessions at a time.

> **CAUTION: EACH UPLOAD SENDS AN APP FILE TO THE PROVIDER.** Upload only the app
> file that the person named for this run, and never a build that another person
> owns.

> **CAUTION: CREDENTIALS STAY IN THE ENVIRONMENT ONLY.** Do not write the user
> name or the access key in a shell command, a log, a file, or this report. If a
> value reaches a file, rotate the key.

## 4. Equipment and preconditions

- A frozen candidate `horizon` binary and its SHA-256.
- An agent shell with `BROWSERSTACK_USERNAME` and `BROWSERSTACK_ACCESS_KEY`
  exported in the environment.
- One debug `.apk` of a test app for Android, and a signed `.ipa` (or the public
  sample app of the provider) for iOS. Both files are named by the person.
- For optional MA-4 (local backend), an externally started `BrowserStackLocal`
  tunnel process and a local test HTTP endpoint.
- A browser signed in to the provider to inspect the `watch` and `recording`
  links.

## 5. Setup

1. Run the offline loopback suite in the candidate checkout:
   `python3 -B -m unittest discover -s scripts -p 'test_mobile_session.py' -v`.

   Result: All fake-cloud unit tests pass without reaching a real provider.

2. Start the candidate and confirm the bundled `horizon-mobile` skill is
   installed for the agent.

   Result: The agent finds `horizon-mobile/SKILL.md`, its three references, and
   `scripts/mobile_session.py`.

3. Ask the agent: `Which real phones can the mobile skill use today?`

   Result: The agent runs `devices` and answers with real devices and their
   `os_version` for each platform, excluding emulators.

## 6. Tasks

### 6.1 MA-1 — Android: start, type, read back and stop

> **CAUTION: THIS TASK USES DEVICE MINUTES AND UPLOADS THE APK.** Do MA-5 in the
> same run.

1. Ask the agent to upload the debug `.apk`, start one session on a Pixel, type
   `agent@example.test` into the first text field, and read the screen back.

   Result: The agent uploads the `.apk` once, starts one session, reports the
   `watch` link, types into the field, and reports a `screen` row with
   `agent@example.test`.

2. Ask the agent to stop the session with `--passed` and report the `recording`
   link.

   Result: `stop` returns the `recording` link and deletes `.mobile-session.json`
   in the working folder.

### 6.2 MA-2 — iOS: sample app, tap and typed text

> **CAUTION: THIS TASK USES DEVICE MINUTES.** A signed `.ipa` is necessary.

1. Ask the agent to start an iOS session on an iPhone, tap a field by its
   accessibility id, type `hello` with `--enter`, and read the text back.

   Result: The agent starts one iOS session, taps, types, and reads `hello` back.

2. Ask the agent to run `back` on iOS.

   Result: The tool reports the typed error that the iOS driver has no back key,
   and the agent taps an in-app control instead.

3. Stop the session.

   Result: `stop` returns the `recording` link and deletes `.mobile-session.json`.

### 6.3 MA-3 — Idle timeout

> **CAUTION: THIS TASK USES DEVICE MINUTES FOR THE 90 SECONDS OF THE WAIT.**

1. Start a session, read `screen` once, wait 100 seconds without commands, then
   run `status`.

   Result: `status` reports a state other than `running`, confirming the 90
   second idle timeout ended the session. Remove `.mobile-session.json`.

### 6.4 MA-4 — Optional BrowserStack Local tunnel attachment

> **CAUTION: THIS TASK USES DEVICE MINUTES AND EXPOSES A LOCAL PORT THROUGH YOUR
> EXTERNAL TUNNEL.**

1. Start `BrowserStackLocal --key "$BROWSERSTACK_ACCESS_KEY" --local-identifier dev-1`
   externally alongside a local test endpoint.

2. Start a session with `--local --local-identifier dev-1`, verify the app reaches
   the local endpoint, and run `stop`.

   Result: The session connects through the external tunnel without the tool
   spawning `BrowserStackLocal`, and `stop` ends the session cleanly.

### 6.5 MA-5 — Clean-up: no session runs

1. Check `plan.json` as
   [the provider reference](../../../assets/plugins/claude-code/skills/horizon-mobile/references/provider.md)
   describes, and inspect the working folder.

   Result: No session from the run remains `running`, and no
   `.mobile-session.json` remains in the working folder.

## 7. Pass criteria

- Offline loopback tests in `scripts/test_mobile_session.py` pass.
- MA-1 and MA-2 start sessions, interact, read text back, and stop cleanly with
  `recording` links.
- MA-3 proves an idle session terminates after the idle timeout.
- MA-5 proves no session remains running and no credentials appeared in any
  output, log, or file.

## 8. Cleanup

1. Stop every running session and stop any external `BrowserStackLocal` process.
2. Remove screenshots and any leftover `.mobile-session.json`.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). Keep the app file, the
credential and the private build out of the repository.
