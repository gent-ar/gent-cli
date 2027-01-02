"""Synthetic ledger rows of the released version for check-release-downgrade.py."""

import json
import sqlite3

LONG_CHATS = (0, 1, 2)
LONG_SHARE = 0.4
OPEN_CHATS = (3, 4)
TERMINAL_CHATS = (5, 6)
GOALS = {"completed": 7, "setAside": 8}
GOAL_CHATS = tuple(GOALS.values())
ENDINGS = (
    ("ready", None),
    ("ready", None),
    ("interrupted", None),
    ("interrupted", "steered"),
    ("interrupted", "gentdRestarted"),
    ("cancelled", None),
    ("failed", None),
    ("failed", "deliveryUnprovable"),
    ("failed", "providerSessionUnavailable"),
    ("dead", None),
)
TURN_PHASES = {"ready": "completed", "dead": "failed"}
EVENTS_PER_TURN = 16


def conversation(chat):
    return "downgrade-chat-%d" % chat


def run(chat):
    return "downgrade-run-%d" % chat


def goal_id(chat):
    return "downgrade-goal-%d" % chat


def compact(value):
    return json.dumps(value, separators=(",", ":"))


class Ledger:
    def __init__(self, path):
        self.connection = sqlite3.connect(path, isolation_level=None)
        self.connection.execute("PRAGMA synchronous = OFF")
        self.connection.execute("PRAGMA foreign_keys = ON")
        self.epoch = self.one("SELECT epoch FROM host_state")
        self.transcript_cursors = {}
        self.written = 0

    def one(self, statement, *values):
        return self.connection.execute(statement, values).fetchone()[0]

    def insert(self, table, **values):
        statement = "INSERT INTO %s (%s) VALUES (%s)" % (table, ", ".join(values), ", ".join("?" * len(values)))
        return self.connection.execute(statement, tuple(values.values())).lastrowid

    def fact(self, chat, turn, kind, /, **fields):
        scope = {"conversationId": conversation(chat), "runId": run(chat), "turnId": turn}
        fact = {"type": kind, **scope, "hostEpoch": self.epoch, "cursor": 0, **fields}
        self.written += 1
        cursor = self.insert(
            "events",
            event_id="downgrade-activity-%s-%d" % (turn, self.written),
            receipt_id="providerActivity:" + run(chat),
            host_epoch=self.epoch,
            kind="providerActivity",
            payload=compact({**scope, "activity": fact}),
        )
        self.insert(
            "conversation_activity_facts",
            conversation_id=conversation(chat),
            run_id=run(chat),
            host_epoch=self.epoch,
            cursor=cursor,
            payload=compact({**fact, "cursor": cursor}),
            recorded_at_unix_ms=1_700_000_000_000 + cursor,
        )
        return cursor

    def tool(self, chat, turn, tool, name, phase, parent=None, **values):
        activity = {"toolUseId": tool, "toolName": name, "phase": phase, "outputDigest": None, **values}
        if parent is not None:
            activity["parentToolUseId"] = parent
        return self.fact(chat, turn, "toolActivity", activity=activity)

    def transcript(self, chat, turn, kind, text, origin=None):
        cursor = self.transcript_cursors[chat] = self.transcript_cursors.get(chat, 0) + 1
        self.written += 1
        self.insert(
            "agent_chat_transcript_events",
            conversation_id=conversation(chat),
            cursor=cursor,
            event_id="downgrade-transcript-%d-%d" % (chat, cursor),
            turn_id=turn,
            run_id=run(chat),
            kind=kind,
            text=text,
            is_partial=0,
            origin_json=origin,
            recorded_at_unix_ms=1_700_000_000_000 + cursor,
        )

    def begin_turn(self, chat, number):
        turn = "downgrade-turn-%d-%d" % (chat, number)
        self.insert(
            "turns",
            turn_id=turn,
            conversation_id=conversation(chat),
            run_id=run(chat),
            sequence=number + 1,
            phase="active",
            host_epoch=self.epoch,
        )
        self.transcript(chat, turn, "userMessage", "Prompt %d of chat %d" % (number, chat), compact({"kind": "user"}))
        self.fact(chat, turn, "turnStarted")
        return turn

    def end_turn(self, chat, turn, phase, cause=None, **stored):
        fields = {"phase": phase, **({"cause": cause} if cause else {}), **stored}
        self.fact(chat, turn, "terminal", **fields)
        self.connection.execute("UPDATE turns SET phase = ? WHERE turn_id = ?", (TURN_PHASES.get(phase, phase), turn))

    def child(self, chat, turn, number, ends):
        parent, child = "%s-agent-%d" % (turn, number), "%s-child-%d" % (turn, number)
        self.tool(chat, turn, parent, "Agent", "started")
        self.fact(chat, turn, "subagentStarted", childId=child, parentToolUseId=parent)
        self.fact(chat, turn, "workPhase", workId=child, kind="subagent", phase="running")
        self.tool(chat, turn, parent + "-read", "Read", "started", parent=parent)
        if ends:
            self.tool(chat, turn, parent + "-read", "Read", "completed", parent=parent)
            self.fact(chat, turn, "workPhase", workId=child, kind="subagent", phase="done")
            self.tool(chat, turn, parent, "Agent", "completed")

    def turn(self, chat, number):
        turn = self.begin_turn(chat, number)
        phase, cause = ENDINGS[(chat + number) % len(ENDINGS)]
        shell, edit = turn + "-shell", turn + "-edit"
        self.tool(chat, turn, shell, "Bash", "started", input={"command": "cargo check"})
        self.fact(chat, turn, "toolOutput", toolUseId=shell, text="checked\n" * 20, isPartial=False)
        self.tool(chat, turn, shell, "Bash", "completed")
        path = "src/file_%d.rs" % (number % 30)
        self.tool(chat, turn, edit, "Edit", "started", input={"file_path": path})
        self.insert(
            "agent_chat_edited_files",
            conversation_id=conversation(chat),
            run_id=run(chat),
            turn_id=turn,
            path=path,
            cursor=self.tool(chat, turn, edit, "Edit", "completed"),
        )
        self.child(chat, turn, 0, ends=True)
        self.transcript(chat, turn, "assistantMessage", "Reply %d. Shall I continue?" % number)
        self.end_turn(chat, turn, phase, cause)

    def create_chat(self, chat):
        selection = {"provider": "claude", "model": "haiku", "effort": "low", "mode": "agent"}
        self.insert("conversations", conversation_id=conversation(chat))
        self.insert("runs", run_id=run(chat), provider="claude", conversation_id=conversation(chat))
        self.insert("agent_chat_run_selections", run_id=run(chat), **selection)
        self.insert(
            "agent_chat_conversations",
            conversation_id=conversation(chat),
            root_run_id=run(chat),
            workspace_id="downgrade-workspace",
            **selection,
        )

    def leave_work_open(self, chat, number):
        turn = self.begin_turn(chat, number)
        self.tool(chat, turn, turn + "-server", "Bash", "started", input={"command": "serve"})
        self.tool(chat, turn, turn + "-server", "Bash", "background")
        self.child(chat, turn, 0, ends=False)
        if chat == OPEN_CHATS[0]:
            self.end_turn(chat, turn, "ready")

    def goal(self, chat):
        record = goal_record(chat, 1, "paused", "userPaused")
        self.insert(
            "conversation_goals",
            goal_id=goal_id(chat),
            conversation_id=conversation(chat),
            revision=1,
            status="paused",
            record_json=compact(record),
        )
        self.fact(chat, "downgrade-turn-%d-0" % chat, "goalUpdated", goal=record)


def goal_record(chat, revision, status, reason):
    return {
        "schemaVersion": 2,
        "binding": {"goalId": goal_id(chat), "conversationId": conversation(chat)},
        "revision": revision,
        "status": status,
        "reason": reason,
        "objective": "Finish chat %d" % chat,
        "note": None,
        "timeUsedSeconds": 5,
        "activeSince": None,
        "tokensUsed": 10,
        "tokenBudget": None,
        "turnsWithoutProgress": 0,
        "accountedThroughOrdinal": 0,
        "createdAt": 1_700_000_000,
        "updatedAt": 1_700_000_000 + revision,
    }


def turns_of(chat, chats, events):
    if chat in LONG_CHATS:
        return max(1, int(events * LONG_SHARE / len(LONG_CHATS) / EVENTS_PER_TURN))
    return max(1, round(events * (1 - LONG_SHARE) / (chats - len(LONG_CHATS)) / EVENTS_PER_TURN))


def write(path, work):
    ledger = Ledger(path)
    try:
        work(ledger)
        ledger.connection.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        return ledger.written
    finally:
        ledger.connection.close()


def seed(path, chats, events):
    def work(ledger):
        ledger.insert("workspaces", workspace_id="downgrade-workspace", canonical_path="/downgrade-workspace")
        for chat in range(chats):
            ledger.connection.execute("BEGIN")
            ledger.create_chat(chat)
            turns = turns_of(chat, chats, events)
            for number in range(turns):
                ledger.turn(chat, number)
            if chat in OPEN_CHATS:
                ledger.leave_work_open(chat, turns)
            if chat in GOAL_CHATS:
                ledger.goal(chat)
            ledger.connection.execute("COMMIT")

    return write(path, work)


def add_current_values(path):
    def work(ledger):
        ledger.connection.execute("BEGIN")
        for chat, cause in zip(TERMINAL_CHATS, ("storageFull", "providerInterrupted")):
            number = ledger.one("SELECT COUNT(*) FROM turns WHERE run_id = ?", run(chat))
            ledger.transcript_cursors[chat] = ledger.one(
                "SELECT MAX(cursor) FROM agent_chat_transcript_events WHERE conversation_id = ?", conversation(chat)
            )
            turn = ledger.begin_turn(chat, number)
            ledger.end_turn(chat, turn, "interrupted", current={"cause": cause})
        chat = GOALS["setAside"]
        released = goal_record(chat, 2, "paused", "userPaused")
        current = goal_record(chat, 2, "setAside", "userContinued")
        ledger.connection.execute(
            "UPDATE conversation_goals SET revision = 2, status = 'setAside', record_json = ? WHERE goal_id = ?",
            (compact(released), goal_id(chat)),
        )
        ledger.insert("conversation_goal_records", goal_id=goal_id(chat), revision=2, record_json=compact(current))
        ledger.fact(chat, "downgrade-turn-%d-0" % chat, "goalUpdated", goal=released, current={"goal": current})
        ledger.connection.execute("COMMIT")

    write(path, work)
