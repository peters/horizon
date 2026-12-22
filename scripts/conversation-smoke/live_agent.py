"""A synthetic agent program with a live region.

The program writes finished rows one time. It draws its live region (the running
reply, the status row and the input field) again for each change, with the cursor
movement of the real agent programs. After a resize, a compaction or a live region
that is higher than the screen, it clears the screen and the scrollback and writes
its transcript again. All text is synthetic.
"""

import shutil
import signal
import sys
import time

CLEAR_ALL = "\x1b[2J\x1b[3J\x1b[H"
START_UPDATE = "\x1b[?2026h"
END_UPDATE = "\x1b[?2026l"


def prompt(text, width):
    return f"\x1b[48;2;55;55;55m{'❯ ' + text:<{width}}\x1b[0m\r\n\r\n"


def tools(turn, count):
    return "".join(
        f"● Bash(read-log --pier {turn:04} --part {call:02})\r\n"
        f"  ⎿  Part {turn:04}-{call:02} holds {call} rows.\r\n\r\n"
        for call in range(1, count + 1)
    )


def table(turn, rows):
    body = "".join(
        "  ├──────────────┼──────────────┤\r\n"
        f"  │ S{turn:04}-{row:02}     │ L{turn:04}-{row:02} m   │\r\n"
        for row in range(1, rows + 1)
    )
    return (
        "  ┌──────────────┬──────────────┐\r\n  │ Station      │ Level        │\r\n"
        f"{body}  └──────────────┴──────────────┘\r\n"
    )


def reply(rows):
    points = "".join(f"  - Survey point {row:03} holds a clear mark.\r\n" for row in range(1, rows + 1))
    return f"● The survey of the outer pier starts now.\r\n\r\n{points}\r\n"


def status(seconds):
    return (
        f"\x1b[38;2;215;119;87m✻ Measuring…\x1b[39m ({seconds}s · ↓ {seconds * 40} tokens · esc to interrupt)\r\n\r\n"
    )


def finished_turn(turn, width):
    parts = [prompt(f"Turn {turn:04}: inspect tide gauge {turn:04}.", width)]
    form = turn % 4
    if form == 0:
        parts.append(tools(turn, 3))
    elif form == 1:
        parts.append(f"● Gauge {turn:04} table.\r\n\r\n{table(turn, 4)}\r\n")
    elif form == 2:
        parts.append(
            f"● Gauge {turn:04} script.\r\n\r\n  ```sh\r\n  read-gauge --id {turn:04}\r\n"
            f"  plot-gauge --id {turn:04}\r\n  ```\r\n\r\n"
        )
    parts.append(
        f"● Gauge {turn:04} is steady at the pier.\r\n\r\n"
        f"  - Level {turn:04} stays below the mark.\r\n  - Salinity {turn:04} stays at its mean.\r\n\r\n"
    )
    return "".join(parts)


QUESTION = (
    "────────────────────────────────────────────────────\r\n"
    "Bash command\r\n\r\n  move-buoy --pier 41\r\n\x1b[2m  Move the test buoy\x1b[0m\r\n\r\n"
    "Do you want to proceed?\r\n❯ 1. Yes\r\n  2. Yes, and don't ask again\r\n  3. No\r\n\r\nEsc to cancel"
)

TALL_QUESTION = QUESTION.replace(
    "  move-buoy --pier 41\r\n",
    "".join(f"  move-buoy --pier {pier} &&\r\n" for pier in range(41, 59)) + "  move-buoy --pier 59\r\n",
)


class LiveAgent:
    """The terminal output of one program run."""

    def __init__(self, turns, step_seconds, out=None):
        self.out = out or sys.stdout.buffer
        self.step_seconds = step_seconds
        self.width = min(118, shutil.get_terminal_size((118, 40)).columns - 2)
        self.turns = turns
        self.finished = [lambda width, turn=turn: finished_turn(turn, width) for turn in range(1, turns + 1)]
        self.live = ""
        self.waiting = False
        self.live_rows = 0

    def transcript(self):
        return "".join(part(self.width) for part in self.finished)

    def region(self, live):
        self.live = live
        rule = "─" * self.width
        band = ""
        entry = "❯\u00a0\x1b[7m \x1b[0m"
        if self.waiting:
            band = (
                f"\x1b[48;2;55;55;55m\x1b[38;2;153;153;153m{'❯ Then examine the inner pier.':<{self.width}}\x1b[0m\r\n"
                "\x1b[38;2;153;153;153m  ⎿  Queued · ctrl+enter to send now\x1b[0m\r\n\r\n"
            )
            entry = "\x1b[38;2;153;153;153m❯\u00a0\x1b[0m\x1b[7mP\x1b[0;2mress up to edit queued messages\x1b[0m"
        region = f"{band}{live}{rule}\r\n{entry}\r\n{rule}\r\n  ? for shortcuts"
        self.live_rows = region.count("\r\n") + 1
        return region

    def erase(self):
        return f"\x1b[{self.live_rows - 1}A\r\x1b[J" if self.live_rows > 1 else "\r\x1b[J"

    def write(self, text):
        self.out.write((START_UPDATE + text + END_UPDATE).encode())
        self.out.flush()

    def step(self, factor=1.0):
        time.sleep(self.step_seconds * factor)

    def start(self):
        self.write(self.transcript() + self.region(""))

    def draw(self, live):
        self.commit("", live)

    def commit(self, finished, live):
        erase = self.erase()
        if finished:
            self.finished.append(lambda _width: finished)
        self.write(erase + finished + self.region(live))

    def redraw(self, live=None):
        """Clear everything and write the transcript again."""
        self.write(CLEAR_ALL + self.transcript() + self.region(self.live if live is None else live))

    def resized(self, *_signal):
        width = min(118, shutil.get_terminal_size((118, 40)).columns - 2)
        if width != self.width:
            self.width = width
            self.redraw()

    # Scenarios

    def ask(self, text):
        self.commit(prompt(text, self.width), status(1))
        self.step()

    def stream(self):
        self.ask("Turn 0041: survey the outer pier.")
        for count in range(1, 25):
            self.draw(reply(count) + status(count))
            self.step(0.25)
        self.commit(reply(24), "")

    def tool_group(self):
        self.ask("Turn 0042: check the piers.")
        for count in range(1, 9):
            self.draw(tools(42, count) + status(count))
            self.step(0.5)
        self.commit(tools(42, 8), status(9))
        self.step()
        self.commit(reply(6), "")

    def table(self):
        self.ask("Turn 0043: list the stations.")
        for rows in range(1, 9):
            self.draw(f"● Stations.\r\n\r\n{table(43, rows)}\r\n{status(rows)}")
            self.step(0.5)
        self.commit(f"● Stations.\r\n\r\n{table(43, 8)}\r\n", "")

    def redraws(self):
        for count in range(1, 4):
            self.redraw(reply(count * 4) + status(count))
            self.step(2.0)
        self.redraw("")

    def show_question(self, question):
        self.draw(status(2))
        self.step()
        erase = self.erase()
        self.write(erase + question)
        self.live_rows = question.count("\r\n") + 1
        self.step(3.0)

    def question(self):
        self.ask("Turn 0044: move the buoy.")
        self.show_question(QUESTION)
        self.commit(reply(5), "")

    def tall_question(self):
        """A high question card goes away and the agent prints nothing more."""
        self.ask("Turn 0046: move all buoys.")
        self.show_question(TALL_QUESTION)
        self.draw("")

    def long_group(self):
        """The newest rows are one long tool group and a short reply."""
        self.finished += [lambda _width: tools(47, 900), lambda _width: reply(5)]
        self.redraw("")

    def queue(self):
        self.ask("Turn 0045: measure the inner pier.")
        self.waiting = True
        self.draw(status(2))
        self.step(2.0)
        self.waiting = False
        self.draw(status(3))
        self.step()
        self.commit(reply(5), "")

    def status_line(self):
        for count in range(1, 7):
            self.draw(status(count) if count % 2 else "")
            self.step(0.5)
        self.draw("")

    def compact(self):
        """Keep the last half of the turns below a summary."""
        summary = "✻ Conversation compacted (ctrl+o for history)\r\n\r\n"
        self.finished = [lambda _width: summary] + self.finished[len(self.finished) // 2 :]
        self.redraw("")


SCENARIOS = {
    "stream": LiveAgent.stream,
    "tools": LiveAgent.tool_group,
    "table": LiveAgent.table,
    "redraw": LiveAgent.redraws,
    "question": LiveAgent.question,
    "queue": LiveAgent.queue,
    "status": LiveAgent.status_line,
    "compact": LiveAgent.compact,
    "tall-question": LiveAgent.tall_question,
    "long-group": LiveAgent.long_group,
}


def run(names, turns, start_after, step_seconds):
    """Write the transcript, wait, and run each named scenario."""
    agent = LiveAgent(turns, step_seconds)
    signal.signal(signal.SIGWINCH, agent.resized)
    agent.start()
    deadline = time.monotonic() + start_after
    while (left := deadline - time.monotonic()) > 0.0:
        time.sleep(left)
    for name in names:
        SCENARIOS[name](agent)
        agent.step(2.0)
