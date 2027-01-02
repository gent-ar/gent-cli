# Background commands

A shell command that keeps running detached from its turn (Claude `run_in_background`, a Codex
unified-exec terminal still open when its turn ends) is `toolActivity{phase:"background"}` for its
own `toolUseId`, instead of `completed` at launch. It is live work: count it as running, and keep it
open past its turn's `terminal` (it is never settled `failed` by the terminal). Its end is one later
`toolActivity` for the same `toolUseId`, scoped to the turn that launched it: `completed`, `failed`,
or `interrupted` when Stop or Send now ended it. Stop and Send now end every background command of
the run (Claude `stop_task` per open task, sub-agents included, Codex `thread/backgroundTerminals/clean`, Gent local
`session/cancel` for each ACP session with a background command). Example, Claude:

```json
{"type":"toolActivity","turnId":"T","activity":{"toolUseId":"toolu_1","toolName":"PowerShell","phase":"started"}}
{"type":"toolActivity","turnId":"T","activity":{"toolUseId":"toolu_1","toolName":"PowerShell","phase":"background"}}
{"type":"terminal","turnId":"T","phase":"ready"}
{"type":"toolActivity","turnId":"T","activity":{"toolUseId":"toolu_1","toolName":"PowerShell","phase":"completed"}}
```

While one runs, the run stays live (it keeps being polled and is not reaped as idle) and still accepts the next prompt.
`run_live_status` counts it as live command work, so Stop stays offered and an interrupt of an ended
turn reports `backgroundWorkRunning: true`. An end that a later run of the same conversation reports
is filed under the launching run and turn.

Claude reports `session_state_changed` `idle` as soon as the launching turn's `result` is written,
while the command still runs. When the command ends, Claude writes `task_updated` and
`task_notification` on its own, then `running`, a continuation turn about the result, and `idle`
again; after `stop_task` it writes the end and `idle`. The Claude driver therefore reports the
session idle only when no background command of the run is open, so the run is polled until that
last `idle` and the end and continuation are recorded when Claude emits them.

A command or sub-agent that starts in the foreground can move to the background while it runs:
Claude can move a command that reaches its timeout (documented by Claude, not captured), and Gent
asks for the move when a joined message waits (`docs/agent-chat-turn-steer.md`). Claude then reports `task_updated` with
`patch.is_backgrounded: true` for the `task_id` that `task_started` announced with
`is_backgrounded: false`, not a second `task_started`, and answers the tool call. From that frame on
the work is the same as work launched in the background: a command is `background` with one later
end, held open for idle and ended by `stop_task`, and a sub-agent is a started child with its own
end. A foreground command that ends in its turn is never `background`.

Only a command that started executing becomes `background`. A Codex command whose approval
request is still unanswered when its turn ends never ran: it ends with that turn, `interrupted`
when Stop ended the turn, otherwise `failed`. An approved command still running then is
`background` as above.

An open sub-agent is live work the same way. Claude keeps its session `running`
(`requires_action` while one asks) until its background agents end: recorded on 2.1.358, the launching
turn's `result` came at 5 s without an `idle`, the agent's `task_notification` at 42 s, and the only
`idle` at 43 s, after the turn that answers the notification. A background command is the opposite:
`idle` came with the `result` at 10 s and the command ended at 40 s. Both recordings are in
`crates/gent-drivers/tests/claude_background_work`. Gentd therefore ends a sub-agent still open when
Claude reports `idle`. Codex reports its root thread idle while a spawned thread still works, so
the Codex driver reports the session idle only when no command and no spawned thread of the run is
open. A sub-agent's permission request or question made while no turn is open is recorded when the
provider sends it, and its end settles the sub-agent then.

Every background command gets an end, whatever stops it. The store owns one rule
(`gent-store` `background_tools`): a toolUseId whose latest `toolActivity` phase is `background` is
open. One recorded before the current epoch's floor reads ended as `failed`, with the
`gentdRestarted` notice, in every read's `liveness.ended` (nothing is written at startup), for
every provider. A Gent local runtime that is stopped or
replaced (a failed or interrupted turn, a drain failure, a relaunch for a new selection) ends its
conversation's open ones at release: `interrupted` when a Stop caused it, otherwise `failed`. A
Claude or Codex process ends its run's open ones, its open sub-agents (`interrupted`) and their open tools the same way: `interrupted` when Gentd releases it
(a permission or executable change, warm-pool eviction, a session upgrade), `failed` when it exits
or its run fails.

Gent local (Claurst) reports a background command over ACP as a tool call still `in_progress` when
`session/prompt` answers, then one later `tool_call_update` for the same `toolCallId`: `completed`,
`failed` with `rawOutput.status` `cancelled` (`interrupted`), or another `failed` (`failed`). Gentd
keeps reading Claurst's stdout after the terminal while one is open, records the end under the
launching turn, and keeps the runtime from being reaped. A Stop with no running turn sends
`session/cancel` for the stopped run's sessions that have one (never another conversation's);
Claurst never re-arms a cancelled session, so the next prompt opens a fresh one. When Claurst exits
with one open, Gentd ends it `failed`.
