#!/usr/bin/env python3
import argparse
import json
import os
import re
import socket
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
FAKE_CLAUDE = TOOLS.parent / "crates/gentd/testdata/fake-claude-stream-json.py"
CAPABILITIES = [
    "agent-chat-bounded-output-v1",
    "agent-chat-intents-v1",
    "agent-chat-projection-v1",
    "agent-chat-projection-window-v1",
    "agent-chat-summary-follow-v1",
    "agent-chat-transcript-import-v1",
    "agent-chat-turn-follow-v1",
]
SELECTION = {"provider": "claude", "model": "haiku", "effort": "medium", "mode": "agent"}
PIECES = 400
PIECE = re.compile(r"lighthouse@(\d+) ")
WINDOW_TURNS = 20
OPENINGS = 10
CONNECT_SECONDS = 60


def pipe_name(data_dir):
    value = 0xCBF29CE484222325
    for byte in str(data_dir).encode():
        value = ((value ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return r"\\.\pipe\gentd-%016x" % value


def connect(data_dir):
    if os.name == "nt":
        return open(pipe_name(data_dir), "r+b", buffering=0)
    with socket.socket(socket.AF_UNIX) as connection:
        connection.connect(str(data_dir / "gentd.sock"))
        return connection.makefile("rwb", buffering=0)


class Client:
    def __init__(self, data_dir):
        deadline = time.time() + CONNECT_SECONDS
        while True:
            try:
                self.stream = connect(data_dir)
                break
            except OSError:
                if time.time() > deadline:
                    raise
                time.sleep(0.05)
        self.write({"type": "hello", "body": {"protocolMin": 1, "protocolMax": 1, "capabilities": CAPABILITIES}})
        negotiated = self.read()
        assert negotiated["type"] == "negotiated", negotiated

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.stream.close()

    def write(self, frame):
        body = json.dumps(frame).encode()
        self.stream.write(struct.pack(">I", len(body)) + body)

    def exactly(self, count):
        body = b""
        while len(body) < count:
            piece = self.stream.read(count - len(body))
            if not piece:
                raise EOFError("gentd closed the connection")
            body += piece
        return body

    def read(self):
        return json.loads(self.exactly(struct.unpack(">I", self.exactly(4))[0]))

    def ask(self, kind, body):
        self.write({"type": kind, "body": body})
        reply = self.read()
        assert reply["type"] != "error", (kind, reply)
        return reply["body"]


def create(commands, key, workspace):
    body = {"requestId": key, "receiptId": key, "workspacePath": str(workspace), "selection": SELECTION}
    created = commands.ask("createConversation", body)
    return created["conversationId"], created["runId"]


def send(commands, key, conversation, text):
    body = {"requestId": key, "receiptId": key, "conversationId": conversation, "text": text, "attachmentIds": []}
    commands.ask("sendPrompt", body)


def follow(client, conversation, after, through=None):
    body = {"requestId": "follow", "conversationId": conversation, "afterCursor": {"value": after}}
    if through is not None:
        body["boundedThrough"] = {"value": through}
    client.write({"type": "followConversation", "body": body})
    while True:
        frame = client.read()
        assert frame["type"] in ("delta", "ended"), frame
        if frame["type"] == "ended":
            return
        yield frame["body"]["delta"]


def answers(deltas):
    for delta in deltas:
        event = delta["body"].get("event") if delta["type"] == "transcript" else None
        if event is not None and event["kind"] == "assistantMessage":
            yield event


def follow_turn(data_dir, conversation, run, turn):
    with Client(data_dir) as client:
        body = {"requestId": "turn", "conversationId": conversation, "runId": run, "turnId": turn, "afterCursor": 0}
        client.write({"type": "follow", "body": body})
        frame = client.read()
        while frame["type"] == "event":
            frame = client.read()
        assert frame["type"] == "terminal", frame


def cpu_seconds(process):
    if os.name != "nt":
        clock = subprocess.check_output(["ps", "-o", "time=", "-p", str(process.pid)], text=True)
        return sum(float(part) * 60**place for place, part in enumerate(reversed(re.split("[-:]", clock.strip()))))
    import ctypes

    times = [ctypes.c_ulonglong() for _ in range(4)]
    handle = ctypes.c_void_p(int(process._handle))
    assert ctypes.windll.kernel32.GetProcessTimes(handle, *map(ctypes.byref, times))
    return (times[2].value + times[3].value) / 1e7


def launcher(directory):
    directory.mkdir()
    script = directory / "claude.py"
    script.write_bytes(FAKE_CLAUDE.read_bytes())
    if os.name == "nt":
        path = directory / "claude.cmd"
        path.write_text('@"%s" "%s" %%*\n' % (sys.executable, script))
    else:
        path = directory / "claude"
        path.write_text('#!/bin/sh\nexec "%s" "%s" "$@"\n' % (sys.executable, script))
        path.chmod(0o755)
    return path


class Child:
    def __init__(self, data_dir, commands, key, workspace, failures):
        self.data_dir = data_dir
        self.commands = commands
        self.key = key
        self.conversation, self.run = create(commands, key, workspace)
        self.failures = failures
        self.delays = []
        self.heard = 0
        self.threads = [threading.Thread(target=self.watch, args=(self.follow,), daemon=True)]

    def start(self):
        self.threads[0].start()

    def prompt(self):
        send(self.commands, self.key + "-ask", self.conversation, "TIMED")

    def join(self):
        for thread in self.threads:
            thread.join()

    def watch(self, followed, *arguments):
        try:
            followed(*arguments)
        except Exception as error:
            self.failures.append("%s after %d pieces: %r" % (self.key, len(self.delays), error))

    def follow(self):
        with Client(self.data_dir) as client:
            for event in answers(follow(client, self.conversation, 0)):
                arrived = time.time() * 1000
                if len(self.threads) == 1:
                    turn = (follow_turn, self.data_dir, self.conversation, self.run, event["turnId"])
                    self.threads.append(threading.Thread(target=self.watch, args=turn, daemon=True))
                    self.threads[1].start()
                fresh = [stamp for stamp in map(int, PIECE.findall(event["text"])) if stamp > self.heard]
                self.heard = max([self.heard, *fresh])
                self.delays.extend(arrived - stamp for stamp in fresh)
                if len(self.delays) >= PIECES:
                    return


def import_history(commands, conversation, run, entries):
    for start in range(0, entries, 100):
        batch = [
            {
                "sourceId": "entry-%d" % index,
                "kind": "userMessage" if index % 10 == 0 else "assistantMessage",
                "text": "Entry %d. " % index + "The module keeps one path from input to output. " * 12,
            }
            for index in range(start, min(entries, start + 100))
        ]
        body = {"requestId": "import-%d" % start, "conversationId": conversation, "runId": run, "entries": batch}
        commands.ask("importTranscript", body)


def short_turns(data_dir, commands, conversation, run):
    with Client(data_dir) as client:
        said = answers(follow(client, conversation, head(commands, conversation)))
        ended = None
        for index in range(WINDOW_TURNS + 1):
            send(commands, "short-%d" % index, conversation, "Question %d" % index)
            ended = next(event["turnId"] for event in said if event["turnId"] != ended)
            follow_turn(data_dir, conversation, run, ended)


def head(commands, conversation):
    body = {"requestId": "open", "conversationId": conversation, "transcriptLimit": 1, "activityLimit": 1}
    return commands.ask("conversationSnapshotRequest", body)["snapshot"]["cursor"]["value"]


def open_history(data_dir, commands, conversation):
    request = {"requestId": "open", "conversationId": conversation}
    through = head(commands, conversation)
    page = commands.ask("conversationTurnCursorsRequest", dict(request, limit=WINDOW_TURNS))
    after = 0
    if page["nextBeforeCursor"] is not None:
        first = page["turns"][-1]["firstProjectionCursor"]
        window = dict(request, fromCursor={"value": first}, throughCursor={"value": through})
        commands.ask("conversationWindowRequest", window)
        after = first - 1
    with Client(data_dir) as client:
        for delta in follow(client, conversation, after, through):
            if delta["body"]["cursor"]["value"] >= through:
                return
    raise EOFError("the history ended before cursor %d" % through)


def report_openings(label, data_dir, commands, conversation):
    taken = []
    for _ in range(OPENINGS):
        started = time.perf_counter()
        open_history(data_dir, commands, conversation)
        taken.append((time.perf_counter() - started) * 1000)
    print("  %-20s %s" % (label, spread(taken)))


def drain_summaries(data_dir, failures):
    try:
        with Client(data_dir) as client:
            client.write({"type": "followSummaries", "body": {"requestId": "summaries", "afterCursor": {"value": 0}}})
            while True:
                frame = client.read()
                assert frame["type"] == "delta", frame
    except Exception as error:
        failures.append("summaries: %r" % error)


def spread(values):
    ordered = sorted(values)
    return "median %.0f ms, 95%% %.0f ms, worst %.0f ms" % (
        statistics.median(ordered),
        ordered[int(len(ordered) * 0.95) - 1],
        ordered[-1],
    )


def start_gentd(gentd, root):
    data_dir = root / "data"
    data_dir.mkdir()
    declined = {"defaultSelection": None, "declinedDownloads": ["qwen3-1-7b-q4-k-m"]}
    (data_dir / "model-catalog.json").write_text(json.dumps(declined))
    with open(root / "gentd.log", "wb") as log:
        process = subprocess.Popen(
            [str(gentd), "--data-dir", str(data_dir), "--standalone-authority"],
            env=dict(os.environ, GENT_CLAUDE_EXECUTABLE=str(launcher(root / "cli"))),
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=log,
        )
    return process, data_dir


def stream(process, data_dir, commands, workspace, size, failures):
    chats = [Child(data_dir, commands, "%d-child-%d" % (size, index), workspace, failures) for index in range(size)]
    before, started = cpu_seconds(process), time.time()
    for chat in chats:
        chat.start()
    for chat in chats:
        chat.prompt()
    for chat in chats:
        chat.join()
    spent, wall = cpu_seconds(process) - before, time.time() - started
    assert not failures, failures
    print("%d children, %d pieces each" % (size, PIECES))
    print("  gentd CPU            %.2f s over %.1f s, %.3f ms per piece" % (spent, wall, spent * 1000 / size / PIECES))
    print("  piece delay          " + spread([delay for chat in chats for delay in chat.delays]))
    return spent / size


def measure(gentd, sizes, entries, root):
    workspace = root / "workspace"
    workspace.mkdir()
    process, data_dir = start_gentd(gentd, root)
    try:
        with Client(data_dir) as commands:
            failures = []
            threading.Thread(target=drain_summaries, args=(data_dir, failures), daemon=True).start()
            parent, run = create(commands, "parent", workspace)
            import_history(commands, parent, run, entries)
            print("%d entries of imported history" % entries)
            report_openings("open as imported", data_dir, commands, parent)
            short_turns(data_dir, commands, parent, run)
            report_openings("open after %d turns" % (WINDOW_TURNS + 1), data_dir, commands, parent)
            return [stream(process, data_dir, commands, workspace, size, failures) for size in sizes]
    except (AssertionError, OSError):
        print("gentd exit code %s" % process.poll(), (root / "gentd.log").read_text(errors="replace")[-4000:], sep="\n", file=sys.stderr)
        raise
    finally:
        process.kill()
        process.wait()


def main():
    parser = argparse.ArgumentParser(
        description="Times one gentd while many chats stream. Every provider is the fake Claude CLI."
    )
    parser.add_argument("gentd", type=Path, help="a debug build: release builds refuse GENT_CLAUDE_EXECUTABLE")
    parser.add_argument("--children", type=int, nargs="+", default=[4, 24], help="chats streaming at once, per run")
    parser.add_argument("--history", type=int, default=4000, help="entries imported into the opened chat")
    parser.add_argument("--most-growth", type=float, help="fail when CPU per child grows more than this")
    options = parser.parse_args()
    sizes = list(dict.fromkeys(options.children))
    with tempfile.TemporaryDirectory(prefix="gent-bench-", ignore_cleanup_errors=True) as root:
        costs = measure(options.gentd.resolve(), sizes, options.history, Path(root).resolve())
    growth = costs[-1] / costs[0]
    print("CPU per child grows %.2fx from %d to %d children" % (growth, sizes[0], sizes[-1]))
    if options.most_growth is not None and growth > options.most_growth:
        sys.exit("expected at most %.2fx" % options.most_growth)


main()
