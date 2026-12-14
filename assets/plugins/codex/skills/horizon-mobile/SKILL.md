---
name: horizon-mobile
description: >-
  Drive one app on one real phone of the BrowserStack App Automate device cloud from your own
  shell, one step at a time. Use it when the person asks to test an app on a phone, on Android
  or iOS, on a real device, to tap through a flow of a mobile app, or to prove what a mobile app
  shows. Supports an external BrowserStackLocal tunnel via --local and --local-identifier. This
  skill does not build an app, sign an app, or start a tunnel process.
---

# Horizon mobile

Use this skill to run one app on one real phone and to show what happens on the
screen. The tool `scripts/mobile_session.py` of this skill folder speaks the
WebDriver protocol of the device cloud, so one command of your own shell is one
step of the test.

## Check the test account

In **Settings → Home → Connections**, check the home name first. On a
direct connection with **Full access**, choose **Connect account**. Pick a
saved account, select websites, apps or both, and read the destination on
**Allow**. The account stays available until Horizon exits on that home
or the owner uses **Disconnect** there. Closing the window keeps the grant.

The choices include matching Horizon Secrets on either computer and a
configured OS keyring profile on this device. Use `BROWSERSTACK_USERNAME`
and `BROWSERSTACK_ACCESS_KEY`, optionally with the same prefix such as
`QA_`. Save local changes before choosing a local source. The keyring
profile needs the standard service URL with both Basic credentials in
the OS store. On a device without a keyring the owner can type a pair into
the masked form. Never ask for an access key in chat.

Grants use a snapshot of the selected account. Reconnect after rotating
the original. **Disconnect** leaves the original in place. Named secrets
can still reach new agents on their own computer through their existing
environment policy. To keep them out of that environment, use the direct
form or keyring. Switching homes clears the form. When the result is
unknown, reload the same home first.

The host can hold separate web and app grants until it exits. Withdrawing
one leaves the other intact. An empty web profile after a restart needs
access on that computer. Run the check again after a restart or change of
account. A temporary grant does not add variables to a terminal or change
the account of a standalone script. An existing host environment is a
separate source and can remain available after withdrawal.

For a website, iPhone, Android or native app test, call the Horizon MCP tool
`test_capabilities` with `{}` in the project on the computer that will run
the test. Read `host`, then each product's `access`, counts and `next_step`.
The command `horizon test-capabilities` gives the same read-only report in
a terminal. Both require a running host. Neither needs Settings to be open.
If the host is offline or ambiguous, go back to that project. Do not try a
different computer. An empty environment on a client says nothing about a home.

The check can run before the first build. It does not check the app file,
signing, test environment or a particular device. The script below still
requires its own pair on the computer where it runs. Never ask an agent to
retrieve a stored key to run it.

Use Automate for websites and App Automate for a native app. The two
products can have different accounts and different queues. A web profile
does not authorize an app test. Capacity is a sample. It cannot reserve a
slot or prove that the selected device is available. If access is missing,
ask the owner to connect the account on the computer that runs the test.
Do not ask for a key in the conversation. Get approval for the build,
environment, upload and paid run before starting them.

## Identify a project build

After proposing a launch, direct the person to **App test** in the
workspace sidebar on the same host. A Full client can use **Refresh**.
The person checks the project, environment, commit, digest, device and
cost. Only the person can choose **Upload and run** or **Reuse and run**.
Respect **Decline**. **Stop test** requests cleanup. It cannot certify
release. Check the provider dashboard if an upload or release is unknown.

Use the workspace on the host that owns the checkout. The host handles
one proposal at a time. An agent cannot approve a launch. A changed
project, expired request or changed account requires a fresh decision.
If the host closes during a test, inspect the provider dashboard before
arranging another session.

For a launch check, identify a stable accessibility ID on the initial
screen. A visible element demonstrates that check only. Require a matching
terminal session status to report a release. If the start or end is
unknown, check the provider dashboard before arranging a new test.

On a Linux or macOS test host, run `horizon app-build android` or
`horizon app-build ios` at the project's Git root. This offline check is
available before account setup. Read the full revision, package ID,
environment and SHA-256. A failure includes one next step. Do not copy
an unrelated package into the output folder to satisfy the check.

The committed `.horizon/app-tests.json` profile names the project, test or
staging environment and test identifier for each platform. Use a matching
`app.apk` or `app.aab` with the test marker under `.horizon/test-builds/`.
For iOS, obtain the signed device `app.ipa` and `app.ipa.sig` from the
protected macOS job. The home checks the receipt using the committed
public key. A simulator build or an unsigned package cannot substitute.
See `docs/architecture/mobile-build.md` in the Horizon source for the CI
steps. A marker declares the build settings. Check the intended backend
and trust the selected commit before requesting approval.

A check does not upload a file or reserve a phone. Get consent to both
for this exact build and device before starting work on a provider.

## The model

- One call of the tool does one thing and prints one JSON object. Look at it,
  decide, and call again.
- The session id is in `./.mobile-session.json` of the folder where you run the
  tool. Run every call in the same folder, and name your screenshot files in
  that folder.
- The state file is created with mode `0600` and holds the app id and session
  metadata, never credentials. `stop` deletes it.
- The tool reads `BROWSERSTACK_USERNAME` and `BROWSERSTACK_ACCESS_KEY` from the
  environment. It never prints either of them.
- The provider runs the phone. Horizon starts no emulator, holds no phone,
  starts no `BrowserStackLocal` tunnel, and holds no provider credential of its
  own.

## Preconditions

Do these before the first `start`, and stop and tell the person when one fails.

1. Credentials in the environment. `BROWSERSTACK_USERNAME` and
   `BROWSERSTACK_ACCESS_KEY` must be exported in the shell environment where you
   run `scripts/mobile_session.py`. Never echo, log, or write either value to a
   file.
2. An app file that the person names. The file is `.apk` or `.aab` for Android,
   or a signed `.ipa` for iOS. The repository of the app builds it, as its own
   `AGENTS.md` says. This skill does not build, sign or change an app, and you
   never upload an app that the person did not name.
3. The account. Each minute of a session uses the device minutes of the account
   of the person. Read [Cost and clean-up](#cost-and-clean-up) before `start`.
4. Optional local backend via BrowserStack Local. If the app must reach a
   service on this computer or private network, the person must start
   `BrowserStackLocal` externally first (for example
   `BrowserStackLocal --key "$BROWSERSTACK_ACCESS_KEY"` or with
   `--local-identifier <id>`). Pass `--local` (and `--local-identifier <id>`
   when named) to `start`. This skill never downloads or spawns
   `BrowserStackLocal`.

## The loop

Run the calls in this order. Every call answers one JSON object; a call that
fails prints `{"error": "<text>"}` and exits 1.

### 1. Find the device

```
python3 -B scripts/mobile_session.py devices --platform android
python3 -B scripts/mobile_session.py devices --platform ios --search iPhone
```

Pick a device and its `os_version` from the answer. The list holds real devices
and leaves out an emulator. Show at most 60 rows per call.

### 2. Upload the app

```
python3 -B scripts/mobile_session.py upload /path/to/app-debug.apk
```

The answer holds the app id, such as `bs://<id>`. An upload of a file of 100 MB
can take a minute. Upload one app for one test run and use its id for every
`start` of that run.

### 3. Start the session

```
python3 -B scripts/mobile_session.py start --platform android \
    --device "Google Pixel 8" --os-version 14.0 --app bs://<id> --name "sign-in check"
```

When an external `BrowserStackLocal` tunnel is already running for a local
backend, add `--local` (and `--local-identifier <id>` if the tunnel uses one):

```
python3 -B scripts/mobile_session.py start --platform android \
    --device "Google Pixel 8" --os-version 14.0 --app bs://<id> \
    --name "local-backend check" --local --local-identifier dev-1
```

A start takes about 20 seconds. The answer holds the session, the device, the
app of the session, the elapsed seconds and the `watch` link. Share the `watch`
link with the person if they want to observe the live phone in a browser signed
in to the provider.

A second `start` in one folder is refused while a session is open. That is the
guard that keeps two sessions and two bills from one run.

### 4. Look at the screen

```
python3 -B scripts/mobile_session.py screen
```

The answer holds one row for each element that the person can see, with `kind`,
`text`, `id` when the row names an element, and `tap` for a control. It holds
at most 60 rows and the number of rows that it leaves out; `screen --all` lifts
that cap. Use the rows to choose the next step. Read
[the selectors of Android](references/android.md) or
[the selectors of iOS](references/ios.md) when a row is not what you expect.

### 5. Act

```
python3 -B scripts/mobile_session.py tap --text "Sign in"
python3 -B scripts/mobile_session.py tap --id item-4
python3 -B scripts/mobile_session.py tap --at 120,240
python3 -B scripts/mobile_session.py type --text "agent@example.test"
python3 -B scripts/mobile_session.py type --text "a password" --field 2 --enter
python3 -B scripts/mobile_session.py swipe up
python3 -B scripts/mobile_session.py hide-keyboard
python3 -B scripts/mobile_session.py wait --text "Welcome" --seconds 20
python3 -B scripts/mobile_session.py back
python3 -B scripts/mobile_session.py open
python3 -B scripts/mobile_session.py screenshot step-4.png
```

One command takes 0.3 to 2 seconds. Look at the screen again after each act, and
report progress clearly between major steps.

### 6. Stop the session

```
python3 -B scripts/mobile_session.py stop --passed --reason "the form is signed in"
```

Use `--failed --reason "<text>"` when the test finds a fault. The answer holds
the state of the session, its seconds and the `recording` link of the video and
logs. `stop` ends the session and deletes the state file. Put the `recording`
link in your final answer.

## Facts of a real session

These facts come from real runs on a Google Pixel 8 with Android 14 and on an
iPhone 15 with iOS 17.

- **A session that gets no command for 90 seconds ends.** One command takes 0.3
  to 2 seconds and `start` takes about 20 seconds. Keep the time between two
  commands below 90 seconds, and read `status` after a long pause.
- **`back` can leave the app.** On Android with no keyboard and no screen to go
  back to, the back key closes the app. Run `open` to bring the app back to the
  front, and look at the screen again.
- **A swipe across the keyboard types letters.** The keyboard uses glide typing,
  so a finger that moves over the keys writes a word. `swipe` closes the
  keyboard first and says in its answer whether a keyboard was there.
- **A label of a field is a separate text on Android Compose.** The label near a
  field is its own text row, and it is not the field. `type` with no target uses
  the first text field of the screen, and `--field N` uses another one, counted
  from 1 in reading order.
- **`wait` costs no more than its bound.** It polls the screen every half second
  and answers as soon as a row holds the text. Its default bound is 20 seconds
  and its largest bound is 60.
- **`status` and `start` answer a `watch` link.** The link is the page of the
  provider with a live view of the phone. The person must be signed in to the
  provider in their browser to view it.
- **`stop` answers a `recording` link.** The link holds the video and the logs of
  the session.

## Cost and clean-up

> **CAUTION: EACH MINUTE OF A SESSION USES THE DEVICE MINUTES OF THE ACCOUNT.**
> Always run `stop`. A session that you leave open bills its minutes until the
> provider ends it, which is 90 seconds after the last command at the earliest.

- Run `stop` in the same run as every `start`, also when the test fails.
- Hold at most 2 sessions at a time, and hold them for the shortest time that
  proves the flow.
- Upload an app only when the person named that file. An upload is free, and a
  wrong app costs the minutes of the session that runs it.
- Prove that no session runs before you end your work. Run `status` before the
  last `stop`, and read the `state` of the session.
- A tool that ends with your agent panel ends no session by itself. The provider
  ends a session 90 seconds after its last command. Say this to the person when
  you cannot run `stop`.

## Evidence

- Keep the screenshots in the folder where you run the tool, with a name that
  holds the step: `step-1-start.png`, `step-4-typed.png`.
- Keep the `recording` link of `stop`, and put it in your final answer with the
  verdict and the seconds of the session.
- Put the state, the step count and the result of each step in the final answer.
  A screenshot or a link alone proves no flow.
- Keep a private app, a private account name and a token out of any file that
  you commit and out of any public issue.

## What this skill does not do

- **It starts no `BrowserStackLocal` tunnel process.** `--local` and
  `--local-identifier` attach the session to a tunnel that the person already
  started externally.
- **It sends no gesture with two fingers.** It sends a tap, a swipe with one
  finger and a text. A pinch, a two-finger scroll and a long press are not part
  of this version.
- **It reads no system dialog outside the app.** `screen` reads the app of the
  session. A dialog of the system, such as a permission question of Android, is
  a text of the app only when the app itself draws it.
- **It runs no iOS app that is not signed.** The provider installs a signed
  `.ipa`; an unsigned build fails at `start`.
- **It changes no app.** It does not build, sign, install on a local device,
  edit a release or upload a build for a store.

## References

| Reference | Contents |
|---|---|
| [android](references/android.md) | The rows of `screen` on Android, the selectors of `tap` and `type`, the fields of a Compose screen, and the keyboard |
| [ios](references/ios.md) | The rows of `screen` on iOS, the selectors of `tap` and `type`, and a signed build |
| [provider](references/provider.md) | The REST and WebDriver calls of the tool, BrowserStack Local capabilities, the device list command, and the shape of a second provider |
