---
name: horizon-stories
description: Write `[show <slug>]` lines so a Horizon story shows the best result for each finished piece (film, number, local preview address, question, or pull request pictures).
---

# Horizon stories (`show` line)

Write a `show` line when you finish one concrete result that a person can see.
Put one plain line alone in its own paragraph (at most one per finished piece).
It can stand directly before the `[lane <slug>]` line, separated by a blank line.

Format:

```text
[show <slug>] <title> | <kind>: <value> | says: <one sentence> | step: <n> | pr: #123
```

- `<slug>` must match the lane slug of the current story.
- `<title>` is 1 to 120 characters.
- Give exactly one kind field. `says`, `step`, and `pr` are optional.

## The five kinds

- `film: <path>` (MP4 or animated GIF inside the session folder):
  `[show board-demo] Login walkthrough | film: .artifacts/login.mp4 | says: Opens in one tap. | step: 1`
- `number: <before> -> <after> <unit>` (unit is optional, each part at most 32 characters):
  `[show board-demo] Faster search | number: 140 -> 28 ms | says: Five times faster. | step: 2`
- `try: <address>` (`http://` or `https://` on `localhost`, `127.0.0.1`, or `[::1]` with a port):
  `[show board-demo] Preview page | try: http://localhost:5173/demo | says: Try the new filter.`
- `question: <one sentence>` (something for the person to answer; pair with `needs_you` on the lane line when waiting):
  `[show board-demo] Export format | question: Should CSV keep empty columns?`
- `pictures` (no value; shows the pictures attached to the pull request of the piece):
  `[show board-demo] Updated cards | pictures | says: Light and dark theme. | pr: #42`

## Recording a film

- Web page: use the `browser_video` tool from `horizon-browser`.
- Mobile or native app: use `horizon-mobile` or a recorder of the project.
- Save the file inside the folder of the current session (for example `.artifacts/login.mp4`).
  Do not place it outside the session folder, do not link to it through a symbolic link, and do not commit it to git.

## Privacy and safety

Never put private content, a secret, a token, a real home path, a real host name, or a real person's name into a `show` line or a recorded film.
Use synthetic data only.
