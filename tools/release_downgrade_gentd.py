"""Drives one gentd over its local IPC for check-release-downgrade.py. No provider starts."""

import json
import os
import socket
import struct
import subprocess
import time

from release_downgrade_ledger import conversation

OPEN_SECONDS = 600


def connect(data_dir):
    if os.name != "nt":
        with socket.socket(socket.AF_UNIX) as connection:
            connection.connect(str(data_dir / "gentd.sock"))
            return connection.makefile("rwb", buffering=0)
    value = 0xCBF29CE484222325
    for byte in str(data_dir).encode():
        value = ((value ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return open(r"\\.\pipe\gentd-%016x" % value, "r+b", buffering=0)


class Session:
    def __init__(self, stream, capabilities):
        self.stream = stream
        self.write("hello", {"protocolMin": 1, "protocolMax": 1, "capabilities": capabilities})
        negotiated = self.read("negotiated")["capabilities"]
        assert set(negotiated) == set(capabilities), "gentd offers only %s" % negotiated

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.stream.close()

    def write(self, kind, body):
        frame = json.dumps({"type": kind, "body": body}).encode()
        self.stream.write(struct.pack(">I", len(frame)) + frame)

    def exactly(self, count):
        body = b""
        while len(body) < count:
            piece = self.stream.read(count - len(body))
            assert piece, "gentd closed the connection"
            body += piece
        return body

    def read(self, *kinds):
        frame = json.loads(self.exactly(struct.unpack(">I", self.exactly(4))[0]))
        assert frame["type"] in kinds, frame
        return frame["body"]

    def ask(self, kind, body, reply):
        self.write(kind, body)
        return self.read(reply)


class Gentd:
    def __init__(self, executable, data_dir, capabilities):
        self.data_dir, self.capabilities = data_dir, capabilities
        environment = {key: value for key, value in os.environ.items() if not key.startswith("GENT_")}
        self.log = open(data_dir.parent / "gentd.log", "ab")
        started = time.perf_counter()
        self.process = subprocess.Popen(
            [str(executable), "--data-dir", str(data_dir), "--agent-chat-authority"],
            env=environment,
            stdin=subprocess.DEVNULL,
            stdout=self.log,
            stderr=self.log,
        )
        try:
            self.commands = self.session()
        except BaseException:
            self.stop()
            raise
        self.open_seconds = time.perf_counter() - started

    def session(self):
        deadline = time.perf_counter() + OPEN_SECONDS
        while True:
            assert self.process.poll() is None, "gentd exited"
            try:
                return Session(connect(self.data_dir), self.capabilities)
            except OSError:
                assert time.perf_counter() < deadline, "gentd did not open"
                time.sleep(0.02)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.commands.stream.close()
        self.stop()

    def stop(self):
        self.process.kill()
        self.process.wait()
        self.log.close()

    def summary(self, chat):
        return self.commands.ask("summaryRequest", {"conversationId": conversation(chat)}, "summary")

    def snapshot(self, chat):
        body = {"requestId": "snapshot", "conversationId": conversation(chat), "transcriptLimit": 100, "activityLimit": 100}
        snapshot = self.commands.ask("conversationSnapshotRequest", body, "conversationSnapshot")["snapshot"]
        assert not snapshot["unreadable"], (chat, snapshot["unreadable"])
        return snapshot

    def goal(self, kind, chat, **body):
        body = {"requestId": "%s-%d" % (kind, chat), "conversationId": conversation(chat), **body}
        return self.commands.ask(kind, body, "goal")["goal"]

    def records(self, chat):
        through = self.snapshot(chat)["cursor"]
        body = {
            "requestId": "follow",
            "conversationId": conversation(chat),
            "afterCursor": {"value": 0},
            "boundedThrough": through,
        }
        records = []
        with self.session() as session:
            session.write("followConversation", body)
            while True:
                delta = session.read("delta")["delta"]
                assert delta["type"] != "unreadableRecord", (chat, delta)
                if delta["type"] in ("activity", "transcript"):
                    records.append(delta["body"].get("fact") or delta["body"]["event"])
                if delta["body"]["cursor"]["value"] >= through["value"]:
                    return records
