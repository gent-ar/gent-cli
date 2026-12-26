#!/usr/bin/env python3
import json
import os
import queue
import signal
import sys
import threading
import time
import uuid

ROOT = os.path.dirname(os.path.abspath(__file__))
SESSIONS = os.path.join(ROOT, "sessions")
ARGV = sys.argv[1:]
PERSISTENT = "--no-session-persistence" not in ARGV
REPLAY = "--replay-user-messages" in ARGV
PENDING = []
QUEUED = []
LINES = queue.Queue()


def emit(frame):
    sys.stdout.write(json.dumps(frame) + "\n")
    sys.stdout.flush()


class Interrupted(Exception):
    pass


def read_input():
    for line in sys.stdin.buffer:
        if not heard_before(json.loads(line)):
            LINES.put(line)
    LINES.put(None)


def heard_marker(frame):
    return os.path.join(ROOT, "heard-" + str(frame.get("uuid")))


def heard_before(frame):
    heard = os.path.exists(heard_marker(frame))
    if heard:
        emit({"type": "command_lifecycle", "command_uuid": frame["uuid"], "state": "completed"})
    return heard


def read_frame(timeout):
    try:
        line = LINES.get(timeout=timeout)
    except queue.Empty:
        return None
    if line is None:
        sys.exit(0)
    return json.loads(line)


def transcript(session_id):
    return os.path.join(SESSIONS, session_id + ".jsonl")


def history(session_id):
    if not PERSISTENT:
        return []
    with open(transcript(session_id)) as handle:
        return [json.loads(line) for line in handle]


def user_text(frame):
    return "".join(block.get("text", "") for block in frame["message"]["content"] if block.get("type") == "text")


def accept(session_id, frame):
    if REPLAY:
        heard_as = frame.get("uuid") or str(uuid.uuid4())
        emit({"type": "user", "message": frame["message"], "session_id": session_id, "isReplay": True, "uuid": heard_as})
    if PERSISTENT:
        with open(transcript(session_id), "a") as handle:
            handle.write(json.dumps(user_text(frame)) + "\n")
        if "uuid" in frame:
            open(heard_marker(frame), "w").close()


def chunks(session_id, text):
    if text.startswith("TIMED"):
        return ("lighthouse@%d " % (time.time() * 1000) for _ in range(400))
    if "LONG" in text:
        return ["lighthouse "] * 400
    codes = {word for prior in history(session_id) for word in prior.split() if word.startswith("CODE-")}
    return ["recall: " + (",".join(sorted(codes)) or "nothing")]


def result(session_id, failed):
    usage = {"input_tokens": 10, "cache_creation_input_tokens": 8680, "cache_read_input_tokens": 13607, "output_tokens": 113}
    emit({"type": "result", "subtype": "error_during_execution" if failed else "success", "is_error": failed, "session_id": session_id, "usage": usage})


def ask(session_id, kind, tool_name, tool_use_id, tool_input):
    PENDING.append(kind + str(uuid.uuid4()))
    request = {"subtype": "can_use_tool", "tool_name": tool_name, "tool_use_id": tool_use_id or "toolu-" + PENDING[0], "input": tool_input}
    emit({"type": "control_request", "request_id": PENDING[0], "request": request, "session_id": session_id})


def propose_plan(session_id):
    tool = {"type": "tool_use", "id": "toolu-plan", "name": "ExitPlanMode", "input": {"plan": "1. Create README.md\n2. Add a usage section"}}
    emit({"type": "assistant", "message": {"content": [tool]}, "session_id": session_id})
    ask(session_id, "plan-", "ExitPlanMode", "toolu-plan", tool["input"])


def session_start_hook(session_id, source):
    hook = {"hook_id": str(uuid.uuid4()), "hook_name": "SessionStart:" + source, "hook_event": "SessionStart"}
    emit(dict(hook, type="system", subtype="hook_started", uuid=str(uuid.uuid4()), session_id=session_id))
    output = {"output": "hook\n", "stdout": "hook\n", "stderr": "", "exit_code": 0, "outcome": "success"}
    emit(dict(hook, **output, type="system", subtype="hook_response", uuid=str(uuid.uuid4()), session_id=session_id))


def background_subagent(session_id):
    state = {"type": "system", "subtype": "session_state_changed", "session_id": session_id}
    emit(dict(state, state="running"))
    with open(os.path.join(ROOT, "background-subagent.jsonl")) as handle:
        for line in handle:
            frame = json.loads(line.replace("session-bg", session_id))
            emit(frame)
            if frame["type"] == "result":
                time.sleep(0.5)
    emit(dict(state, state="idle"))


def delta(session_id, text):
    event = {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}
    emit({"type": "stream_event", "event": event, "session_id": session_id})


def requests(frame, subtype):
    return frame.get("type") == "control_request" and frame["request"].get("subtype") == subtype


def listen(seconds, join):
    deadline = None if seconds is None else time.time() + seconds
    while deadline is None or time.time() < deadline:
        frame = read_frame(None if deadline is None else max(0.0, deadline - time.time()))
        if frame is None:
            return
        if requests(frame, "interrupt"):
            raise Interrupted(frame["request_id"])
        if requests(frame, "cancel_async_message"):
            withdraw(frame)
        if frame.get("type") == "user":
            join(frame)


def withdraw(frame):
    message_uuid = frame["request"]["message_uuid"]
    held = [queued for queued in QUEUED if queued.get("uuid") == message_uuid]
    for queued in held:
        QUEUED.remove(queued)
        emit({"type": "command_lifecycle", "command_uuid": message_uuid, "state": "cancelled"})
    answer = {"subtype": "success", "request_id": frame["request_id"], "response": {"cancelled": bool(held)}}
    emit({"type": "control_response", "response": answer})


def cancel_requests():
    for request_id in PENDING:
        emit({"type": "control_cancel_request", "request_id": request_id})


def interrupt(session_id, request_id):
    cancel_requests()
    for queued in QUEUED:
        emit({"type": "command_lifecycle", "command_uuid": queued.get("uuid"), "state": "cancelled"})
    reason = "aborted_tools" if PENDING else "aborted_streaming"
    del PENDING[:], QUEUED[:]
    emit({"type": "result", "subtype": "error_during_execution", "is_error": True, "terminal_reason": reason, "session_id": session_id})
    emit({"type": "control_response", "response": {"subtype": "success", "request_id": request_id}})


def wait_in_tool(session_id):
    ended = os.path.join(ROOT, "wait-ended")
    delta(session_id, "waiting ")
    while not os.path.exists(ended):
        listen(0.05, QUEUED.append)
        with open(os.path.join(ROOT, "held"), "w") as handle:
            handle.write(str(len(QUEUED)))
    os.remove(os.path.join(ROOT, "held"))
    os.remove(ended)
    while QUEUED:
        accept(session_id, QUEUED.pop(0))


def cross(session_id):
    waiting = []
    while not requests(frame := read_frame(None), "interrupt"):
        if frame.get("type") == "user":
            waiting.append(frame)
    QUEUED.extend(waiting)
    emit({"type": "control_response", "response": {"subtype": "success", "request_id": frame["request_id"]}})


def turn(session_id, text, message_uuid=None):
    if message_uuid is not None:
        emit({"type": "command_lifecycle", "command_uuid": message_uuid, "state": "started"})
    if text.startswith("MUTE"):
        listen(None, QUEUED.append)
    if "SUBAGENT" in text:
        return background_subagent(session_id)
    announced = str(uuid.uuid4()) if "ROTATE" in text else session_id
    emit({"type": "system", "subtype": "init", "session_id": announced})
    emit({"type": "stream_event", "event": {"type": "message_start", "message": {}}, "session_id": session_id})
    if text.startswith("SILENT"):
        listen(None, QUEUED.append)
    if "PERMISSION" in text:
        return ask(session_id, "permission-", "Bash", None, {})
    if "PLAN" in text and "plan" in ARGV:
        return propose_plan(session_id)
    if "HOLD" in text:
        delta(session_id, "holding ")
        listen(None, QUEUED.append)
    if "SLOW" in text:
        for step in range(4):
            delta(session_id, "step %d " % step)
            listen(0.4, lambda frame: accept(session_id, frame))
    for _ in range(2 if text.startswith("WAITS") else 0):
        wait_in_tool(session_id)
    if "CROSS" in text:
        delta(session_id, "crossing ")
        cross(session_id)
    if "RACE" in text:
        delta(session_id, "racing ")
        QUEUED.insert(0, read_frame(None))
    reply = ""
    for chunk in chunks(session_id, text):
        reply += chunk
        delta(session_id, chunk)
        listen(0.02, QUEUED.append)
    content = [{"type": "text", "text": reply}]
    emit({"type": "assistant", "message": {"content": content}, "session_id": session_id})
    result(session_id, False)
    while QUEUED and not PENDING:
        taken = QUEUED.pop(0)
        accept(session_id, taken)
        turn(session_id, user_text(taken), taken.get("uuid"))


def refuse(session_id, stderr, error, duration, api_duration):
    sys.stdin.buffer.readline()
    sys.stderr.write(stderr + "\n")
    emit({"type": "result", "subtype": "error_during_execution", "duration_ms": duration, "duration_api_ms": api_duration, "is_error": True, "num_turns": 0, "session_id": session_id, "errors": [error]})
    sys.exit(1)


def main():
    os.makedirs(SESSIONS, exist_ok=True)
    with open(os.path.join(ROOT, "launches.jsonl"), "a") as handle:
        handle.write(json.dumps(ARGV) + "\n")
    resumed = ARGV[ARGV.index("--resume") + 1] if "--resume" in ARGV else None
    chosen = ARGV[ARGV.index("--session-id") + 1] if "--session-id" in ARGV else None
    if resumed is not None and os.path.exists(os.path.join(ROOT, "resume-api-error")):
        refuse(resumed, "API Error: 401 authentication_error", "API Error: 401", 640, 612)
    if resumed is not None and not os.path.exists(transcript(resumed)):
        missing = "No conversation found with session ID: " + resumed
        refuse(resumed, missing, missing, 0, 0)
    if chosen is not None and os.path.exists(transcript(chosen)):
        sys.stderr.write("Error: Session ID " + chosen + " is already in use.\n")
        sys.exit(1)
    while not PERSISTENT and os.path.exists(os.path.join(ROOT, "titles-wait")):
        open(os.path.join(ROOT, "title-running"), "w").close()
        time.sleep(0.05)
    session_id = resumed or chosen or str(uuid.uuid4())
    if PERSISTENT:
        open(transcript(session_id), "a").close()
    if os.path.exists(os.path.join(ROOT, "session-start-hook")):
        session_start_hook(session_id, "resume" if resumed else "startup")

    def interrupted(*_):
        cancel_requests()
        sys.exit(result(session_id, True))

    signal.signal(signal.SIGINT, interrupted)
    threading.Thread(target=read_input, daemon=True).start()
    while True:
        frame = read_frame(None)
        if requests(frame, "cancel_async_message"):
            withdraw(frame)
        elif requests(frame, "interrupt") and PENDING:
            interrupt(session_id, frame["request_id"])
        elif requests(frame, "interrupt"):
            emit({"type": "control_response", "response": {"subtype": "success", "request_id": frame["request_id"]}})
        elif frame.get("type") == "user":
            accept(session_id, frame)
            try:
                if not PENDING:
                    turn(session_id, user_text(frame), frame.get("uuid"))
            except Interrupted as interruption:
                interrupt(session_id, interruption.args[0])
        elif frame.get("type") == "control_response" and PENDING:
            PENDING.clear()
            result(session_id, False)


main()
