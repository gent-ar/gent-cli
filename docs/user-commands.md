# User commands

A person can run a shell command in a conversation's workspace without involving a provider: the
app's `#!` composer prefix and the run button on a code block both send it. Gentd runs the command,
records it as conversation facts and owns its process, so every client, local or remote, renders
the same row and no row stays running after its process is gone.

## Intents

Clients negotiate `agent-chat-user-command-v1` together with `agent-chat-intents-v1`.

`runUserCommand` carries `requestId`, `receiptId`, `conversationId` and `command`. Gentd replies
`userCommandStarted` with `requestId`, the settled `receipt`, `conversationId` and `commandId`.
The command id is the receipt id, so a retry with the same receipt returns the original reply and
never starts a second process. The same receipt with another conversation or command is refused.

`stopUserCommand` carries `requestId`, `receiptId`, `conversationId` and `commandId`. Gentd kills
the command's process tree and replies `userCommandStopRequested` with the same fields and the
settled `receipt`. The end fact follows once the process is gone.

Rejections, matched by code:

| Code | When |
| --- | --- |
| `userCommandInvalid` | The command is empty, longer than 65536 bytes (`MAX_USER_COMMAND_BYTES`), or contains a NUL character. |
| `conversationNotFound` | The conversation does not exist. |
| `conversationArchived` | The conversation is archived. |
| `nothingToInterrupt` | The command to stop has ended, is unknown, or was started by an earlier Gentd run. |
| `unsupportedCapability` | The client did not negotiate `agent-chat-user-command-v1`. |

A command is accepted while a provider turn runs. It never queues a prompt, starts a turn, changes
the selection or adds its output to a provider's context.

## Facts

Commands are conversation activity facts placed outside every turn window, scoped to the
conversation's current run.

- `userCommand` with `commandId`, `command` and `phase`. The start has phase `running`. The end has
  phase `done` (exit code 0), `failed` (non-zero exit code, or the shell could not start, in which
  case `output` holds the reason and there is no `exitCode`) or `interrupted` (stopped), plus
  `exitCode` when the process reported one, `output` (the last 64 KiB of stdout and stderr,
  starting on a whole UTF-8 character) and `totalOutputBytes` (every byte printed, 0 on the start). The end fact
  alone is enough to render the finished row.
- `userCommandOutput` with `commandId` and `text`: what the command printed since the previous
  part, written at most once a second and once more after the process exits, before the end fact.
  Each part is at most 64 KiB and ends on a whole UTF-8 character. The parts of one command hold
  at most the first 1 MiB it printed, in order and without gaps; output past that is counted in
  `totalOutputBytes` and its last 64 KiB is the end fact's `output`. A client that shows a finished
  command renders the end fact's `output`, which is the tail, not the parts.

Each fact has a stable identity (`user-command:<id>:started`, `:output:<n>`, `:ended`), so a
repeated write is one fact.

## Process

Gentd runs `sh -c <command>` (Unix). On Windows it runs `cmd /D /V:ON /S /C "chcp 65001 >nul & cmd
/S /C "!GENT_USER_COMMAND!""` with the command in `GENT_USER_COMMAND`: the nested shell starts after
the code page change, so its output is UTF-8, and a quoted program path with spaces runs as typed,
with the same parsing as `cmd /C` at a prompt. The command runs in the
conversation's workspace, or in the user's home directory when the conversation has none, with
stdin closed, in its own process group. Stop kills the whole tree; a stop that arrives before the
process is registered still ends the command `interrupted` without starting it. After the shell
exits Gentd waits up to one second for the output pipes, so a background grandchild holding them
cannot keep the row running.

A running command is recorded with Gentd's provider processes: an orderly Gentd shutdown kills its
tree, on Windows the daemon's kill-on-close job ends it if Gentd crashes, and on Unix the next Gentd
start stops a group left behind.

## Liveness

While a command runs, `projectionLiveness.liveWork` lists it with kind `command` and its command
id. A command still running when Gentd stops is not resumed: after the next start its last fact is
below the epoch floor, so liveness reports it in `ended` as a `command` with phase `interrupted`,
and clients close the row.
