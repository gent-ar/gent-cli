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
BACKGROUND_SUBAGENT = os.path.join(ROOT, "background-subagent.jsonl")
LINES = queue.Queue()


def emit(frame):
    sys.stdout.write(json.dumps(frame) + "\n")
    sys.stdout.flush()


class Interrupted(Exception):
    def __init__(self, request_id):
        super().__init__(request_id)
        self.request_id = request_id


def read_input():
    for line in sys.stdin.buffer:
        if not heard_before(json.loads(line)):
            LINES.put(line)
    LINES.put(None)


def heard_marker(frame):
    return os.path.join(ROOT, "heard-" + str(frame.get("uuid")))


def heard_before(frame):
    if not os.path.exists(heard_marker(frame)):
        return False
    emit({"type": "command_lifecycle", "command_uuid": frame["uuid"], "state": "completed"})
    return True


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


def remember(session_id, text):
    if PERSISTENT:
        with open(transcript(session_id), "a") as handle:
            handle.write(json.dumps(text) + "\n")


def user_text(frame):
    blocks = frame["message"]["content"]
    return "".join(block.get("text", "") for block in blocks if block.get("type") == "text")


def accept(session_id, frame):
    if REPLAY:
        heard_as = frame.get("uuid") or str(uuid.uuid4())
        emit({"type": "user", "message": frame["message"], "session_id": session_id, "isReplay": True, "uuid": heard_as})
    remember(session_id, user_text(frame))
    if PERSISTENT and "uuid" in frame:
        open(heard_marker(frame), "w").close()


def chunks(session_id, text):
    if "LONG" in text:
        return ["lighthouse "] * 400
    codes = sorted({word for prior in history(session_id) for word in prior.split() if word.startswith("CODE-")})
    return ["recall: " + (",".join(codes) or "nothing")]


def result(session_id, failed):
    usage = {"input_tokens": 10, "cache_creation_input_tokens": 8680, "cache_read_input_tokens": 13607, "output_tokens": 113}
    subtype = "error_during_execution" if failed else "success"
    emit({"type": "result", "subtype": subtype, "is_error": failed, "session_id": session_id, "usage": usage})


def request_permission(session_id):
    PENDING.append("permission-" + str(uuid.uuid4()))
    request = {"subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "toolu-" + PENDING[0], "input": {}}
    emit({"type": "control_request", "request_id": PENDING[0], "request": request, "session_id": session_id})


def propose_plan(session_id):
    plan = {"plan": "1. Create README.md\n2. Add a usage section"}
    tool = {"type": "tool_use", "id": "toolu-plan", "name": "ExitPlanMode", "input": plan}
    emit({"type": "assistant", "message": {"content": [tool]}, "session_id": session_id})
    PENDING.append("plan-" + str(uuid.uuid4()))
    request = {"subtype": "can_use_tool", "tool_name": "ExitPlanMode", "tool_use_id": "toolu-plan", "input": plan}
    emit({"type": "control_request", "request_id": PENDING[0], "request": request, "session_id": session_id})


def session_start_hook(session_id, source):
    hook = {"hook_id": str(uuid.uuid4()), "hook_name": "SessionStart:" + source, "hook_event": "SessionStart"}
    emit(dict(hook, type="system", subtype="hook_started", uuid=str(uuid.uuid4()), session_id=session_id))
    output = {"output": "hook\n", "stdout": "hook\n", "stderr": "", "exit_code": 0, "outcome": "success"}
    emit(dict(hook, **output, type="system", subtype="hook_response", uuid=str(uuid.uuid4()), session_id=session_id))


def session_state(session_id, state):
    emit({"type": "system", "subtype": "session_state_changed", "state": state, "session_id": session_id})


def background_subagent(session_id):
    session_state(session_id, "running")
    with open(BACKGROUND_SUBAGENT) as handle:
        for line in handle:
            frame = json.loads(line.replace("session-bg", session_id))
            emit(frame)
            if frame["type"] == "result":
                time.sleep(0.5)
    session_state(session_id, "idle")


def delta(session_id, text):
    event = {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}
    emit({"type": "stream_event", "event": event, "session_id": session_id})


def interrupt_request(frame):
    return frame.get("type") == "control_request" and frame["request"].get("subtype") == "interrupt"


def listen(seconds, join):
    deadline = None if seconds is None else time.time() + seconds
    while deadline is None or time.time() < deadline:
        frame = read_frame(None if deadline is None else max(0.0, deadline - time.time()))
        if frame is None:
            return
        if interrupt_request(frame):
            raise Interrupted(frame["request_id"])
        if withdraw_request(frame):
            withdraw(frame)
        if frame.get("type") == "user":
            join(frame)


def withdraw_request(frame):
    return frame.get("type") == "control_request" and frame["request"].get("subtype") == "cancel_async_message"


def withdraw(frame):
    message_uuid = frame["request"]["message_uuid"]
    held = [queued for queued in QUEUED if queued.get("uuid") == message_uuid]
    for queued in held:
        QUEUED.remove(queued)
        emit({"type": "command_lifecycle", "command_uuid": message_uuid, "state": "cancelled"})
    answer = {"subtype": "success", "request_id": frame["request_id"], "response": {"cancelled": bool(held)}}
    emit({"type": "control_response", "response": answer})


def interrupt(session_id, request_id):
    for pending in PENDING:
        emit({"type": "control_cancel_request", "request_id": pending})
    for queued in QUEUED:
        emit({"type": "command_lifecycle", "command_uuid": queued.get("uuid"), "state": "cancelled"})
    reason = "aborted_tools" if PENDING else "aborted_streaming"
    PENDING.clear()
    QUEUED.clear()
    emit({"type": "result", "subtype": "error_during_execution", "is_error": True, "terminal_reason": reason, "session_id": session_id})
    emit({"type": "control_response", "response": {"subtype": "success", "request_id": request_id}})


def cross(session_id):
    waiting = []
    while True:
        frame = read_frame(None)
        if interrupt_request(frame):
            QUEUED.extend(waiting)
            emit({"type": "control_response", "response": {"subtype": "success", "request_id": frame["request_id"]}})
            return
        if frame.get("type") == "user":
            waiting.append(frame)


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
        return request_permission(session_id)
    if "PLAN" in text and "plan" in ARGV:
        return propose_plan(session_id)
    if "HOLD" in text:
        delta(session_id, "holding ")
        listen(None, QUEUED.append)
    if "SLOW" in text:
        for step in range(4):
            delta(session_id, "step %d " % step)
            listen(0.4, lambda frame: accept(session_id, frame))
    if "CROSS" in text:
        delta(session_id, "crossing ")
        cross(session_id)
    if "RACE" in text:
        delta(session_id, "racing ")
        QUEUED.insert(0, read_frame(None))
    reply = chunks(session_id, text)
    for chunk in reply:
        delta(session_id, chunk)
        listen(0.02, QUEUED.append)
    content = [{"type": "text", "text": "".join(reply)}]
    emit({"type": "assistant", "message": {"content": content}, "session_id": session_id})
    result(session_id, False)
    while QUEUED and not PENDING:
        taken = QUEUED.pop(0)
        accept(session_id, taken)
        turn(session_id, user_text(taken), taken.get("uuid"))


def main():
    os.makedirs(SESSIONS, exist_ok=True)
    with open(os.path.join(ROOT, "launches.jsonl"), "a") as handle:
        handle.write(json.dumps(ARGV) + "\n")
    resumed = ARGV[ARGV.index("--resume") + 1] if "--resume" in ARGV else None
    chosen = ARGV[ARGV.index("--session-id") + 1] if "--session-id" in ARGV else None
    if resumed is not None and os.path.exists(os.path.join(ROOT, "resume-api-error")):
        sys.stdin.buffer.readline()
        sys.stderr.write("API Error: 401 authentication_error\n")
        emit({"type": "result", "subtype": "error_during_execution", "duration_ms": 640, "duration_api_ms": 612, "is_error": True, "num_turns": 0, "session_id": resumed, "errors": ["API Error: 401"]})
        sys.exit(1)
    if resumed is not None and not os.path.exists(transcript(resumed)):
        sys.stdin.buffer.readline()
        sys.stderr.write("No conversation found with session ID: " + resumed + "\n")
        emit({"type": "result", "subtype": "error_during_execution", "duration_ms": 0, "duration_api_ms": 0, "is_error": True, "num_turns": 0, "session_id": resumed, "errors": ["No conversation found with session ID: " + resumed]})
        sys.exit(1)
    if chosen is not None and os.path.exists(transcript(chosen)):
        sys.stderr.write("Error: Session ID " + chosen + " is already in use.\n")
        sys.exit(1)
    while not PERSISTENT and os.path.exists(os.path.join(ROOT, "titles-wait")):
        open(os.path.join(ROOT, "title-running"), "w").close()
        time.sleep(0.05)
    session_id = resumed or chosen or str(uuid.uuid4())
    if resumed is None and PERSISTENT:
        open(transcript(session_id), "a").close()
    if os.path.exists(os.path.join(ROOT, "session-start-hook")):
        session_start_hook(session_id, "resume" if resumed else "startup")

    def interrupted(*_):
        for request_id in PENDING:
            emit({"type": "control_cancel_request", "request_id": request_id})
        sys.exit(result(session_id, True))

    signal.signal(signal.SIGINT, interrupted)
    threading.Thread(target=read_input, daemon=True).start()
    while True:
        frame = read_frame(None)
        if withdraw_request(frame):
            withdraw(frame)
        elif interrupt_request(frame) and PENDING:
            interrupt(session_id, frame["request_id"])
        elif interrupt_request(frame):
            emit({"type": "control_response", "response": {"subtype": "success", "request_id": frame["request_id"]}})
        elif frame.get("type") == "user":
            accept(session_id, frame)
            try:
                if not PENDING:
                    turn(session_id, user_text(frame), frame.get("uuid"))
            except Interrupted as interruption:
                interrupt(session_id, interruption.request_id)
        elif frame.get("type") == "control_response" and PENDING:
            PENDING.clear()
            result(session_id, False)


main()
