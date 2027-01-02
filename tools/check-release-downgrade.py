#!/usr/bin/env python3
import argparse
import hashlib
import json
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from release_downgrade_gentd import Gentd
from release_downgrade_ledger import (
    GOAL_CHATS,
    GOALS,
    TERMINAL_CHATS,
    add_current_values,
    conversation,
    goal_id,
    seed,
)

OLD_CAPABILITIES = [
    "agent-chat-bounded-output-v1",
    "agent-chat-conversations-v1",
    "agent-chat-projection-v1",
    "goal-v1",
]
NEW_CAPABILITIES = [*OLD_CAPABILITIES, "conversation-background-work-v1"]
NEW_INDEXES = {
    "agent_chat_edited_files_by_turn",
    "conversation_activity_facts_by_background_start",
    "conversation_activity_facts_by_child",
    "conversation_activity_facts_by_child_work",
}
LEAST_FREE_BYTES = 15 * 1024**3


def read_all(gentd, chats):
    summaries, records, spent = {}, {}, []
    for chat in range(chats):
        started = time.perf_counter()
        summaries[chat] = gentd.summary(chat)
        spent.append((time.perf_counter() - started) * 1000)
        records[chat] = gentd.records(chat)
    spent.sort()
    slowest = spent[int(chats * 0.95)]
    print(
        "  %d summaries: median %.1f ms, 95%% %.1f ms, worst %.1f ms; %d records"
        % (chats, statistics.median(spent), slowest, spent[-1], sum(map(len, records.values())))
    )
    return summaries, records, slowest


def digests(records, skipped):
    return {
        chat: hashlib.sha256(json.dumps(read, sort_keys=True).encode()).hexdigest()
        for chat, read in records.items()
        if chat not in skipped
    }


def expect_same_summaries(before, after, skipped):
    for chat, summary in before.items():
        if chat not in skipped:
            read = {key: after[chat].get(key) for key in summary}
            assert read == summary, ("summary changed", chat, summary, read)


def expect_sound(ledger):
    connection = sqlite3.connect(ledger)
    try:
        assert connection.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        assert connection.execute("PRAGMA foreign_key_check").fetchall() == []
        return {name for (name,) in connection.execute("SELECT name FROM sqlite_master WHERE type = 'index'")}
    finally:
        connection.close()


def last_causes(facts):
    return [[fact.get("cause") for fact in facts[chat] if fact.get("type") == "terminal"][-1] for chat in TERMINAL_CHATS]


def old_cli_reads(cli, data_dir, chats):
    for chat in chats:
        for command in (
            ["chat", "summary", "--conversation-id", conversation(chat)],
            ["chat", "detail", "--conversation-id", conversation(chat)],
            ["goal", "show", "--conversation-id", conversation(chat)],
        ):
            subprocess.run(
                [str(cli), "--data-dir", str(data_dir), "--no-autostart", *command],
                check=True,
                stdout=subprocess.DEVNULL,
            )


def check(options, root):
    data_dir, skipped = root / "data", {*GOAL_CHATS, *TERMINAL_CHATS}
    data_dir.mkdir()
    ledger = data_dir / "gent.db"
    with Gentd(options.old, data_dir, OLD_CAPABILITIES):
        pass
    started = time.perf_counter()
    seeded = seed(ledger, options.chats, options.events)
    size = ledger.stat().st_size / 1024**2
    print("seeded %d chats and %d events in %.0f s, %.0f MiB" % (options.chats, seeded, time.perf_counter() - started, size))
    expect_sound(ledger)

    with Gentd(options.old, data_dir, OLD_CAPABILITIES) as old:
        print("released version opened in %.2f s" % old.open_seconds)
        baseline, baseline_facts, _ = read_all(old, options.chats)
    assert sum(map(len, baseline_facts.values())) >= seeded
    baseline_facts = digests(baseline_facts, skipped)

    with Gentd(options.new, data_dir, NEW_CAPABILITIES) as new:
        first_open = new.open_seconds
        print("new version opened the released ledger in %.2f s" % first_open)
        summaries, facts, slowest = read_all(new, options.chats)
        assert not [chat for chat, summary in summaries.items() if "backgroundWork" in summary]
        expect_same_summaries(baseline, summaries, skipped)
        assert digests(facts, skipped) == baseline_facts
        done = new.goal("complete", GOALS["completed"], goalId=goal_id(GOALS["completed"]), expectedRevision=1)
        assert (done["status"], done["reason"]) == ("complete", "userCompleted"), done
    assert NEW_INDEXES <= expect_sound(ledger)
    add_current_values(ledger)

    with Gentd(options.new, data_dir, NEW_CAPABILITIES) as new:
        second_open = new.open_seconds
        print("new version opened it again in %.2f s" % second_open)
        current, facts, _ = read_all(new, options.chats)
        assert last_causes(facts) == ["storageFull", "providerInterrupted"], last_causes(facts)
        assert new.goal("read", GOALS["setAside"])["status"] == "setAside"
        assert current[GOALS["setAside"]]["goal"]["status"] == "setAside"
        if options.old_cli:
            old_cli_reads(options.old_cli, data_dir, skipped)
            print("  the released command line read every chat with new values")
    expect_sound(ledger)

    with Gentd(options.old, data_dir, OLD_CAPABILITIES) as old:
        print("released version opened the upgraded ledger in %.2f s" % old.open_seconds)
        returned, facts, _ = read_all(old, options.chats)
        expect_same_summaries(baseline, returned, skipped)
        assert digests(facts, skipped) == baseline_facts
        assert last_causes(facts) == [None, None]
        assert old.goal("read", GOALS["setAside"])["status"] == "paused"
        assert old.goal("read", GOALS["completed"])["reason"] == "modelCompleted"
        old.goal("clear", GOALS["setAside"], goalId=goal_id(GOALS["setAside"]), expectedRevision=2)
    expect_sound(ledger)

    with Gentd(options.new, data_dir, NEW_CAPABILITIES) as new:
        print("new version opened the returned ledger in %.2f s" % new.open_seconds)
        again, facts, _ = read_all(new, options.chats)
        expect_same_summaries(current, again, skipped)
        assert digests(facts, skipped) == baseline_facts
        assert last_causes(facts) == ["storageFull", "providerInterrupted"]
        assert new.goal("read", GOALS["setAside"]) is None
        assert new.goal("read", GOALS["completed"])["reason"] == "userCompleted"
    expect_sound(ledger)

    for name, measured, most in (
        ("first open, s", first_open, options.most_first_open),
        ("second open, s", second_open, options.most_second_open),
        ("summary read, 95%, ms", slowest, options.most_summary_ms),
    ):
        assert measured <= most, "%s: %.2f is over %.2f" % (name, measured, most)


def main():
    parser = argparse.ArgumentParser(
        description="Upgrades a large synthetic ledger of the released version, returns to that version and upgrades again. No provider starts."
    )
    parser.add_argument("--old", type=Path, required=True, help="the official released gentd")
    parser.add_argument("--old-cli", type=Path, help="the official released gent, read against the new gentd")
    parser.add_argument("--new", type=Path, required=True, help="the release build of gentd to check")
    parser.add_argument("--work", type=Path, required=True, help="existing folder for the temporary ledger")
    parser.add_argument("--chats", type=int, default=1000)
    parser.add_argument("--events", type=int, default=300_000)
    parser.add_argument("--most-first-open", type=float, default=30)
    parser.add_argument("--most-second-open", type=float, default=5)
    parser.add_argument("--most-summary-ms", type=float, default=50)
    options = parser.parse_args()
    assert options.chats >= 20, "at least 20 chats"
    assert shutil.disk_usage(options.work).free >= LEAST_FREE_BYTES, "less than 15 GiB free"
    options.old, options.new = options.old.resolve(), options.new.resolve()
    with tempfile.TemporaryDirectory(prefix="release-downgrade-", dir=options.work, ignore_cleanup_errors=True) as root:
        try:
            check(options, Path(root).resolve())
        except BaseException:
            log = Path(root) / "gentd.log"
            print(log.read_text(errors="replace")[-4000:] if log.exists() else "", file=sys.stderr)
            raise
    print("passed")


main()
